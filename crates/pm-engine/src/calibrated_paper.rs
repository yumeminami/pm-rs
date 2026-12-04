//! Reproduce the active paper accounts' deterministic empirical maker draw.
//! CPython 3.12 string seeding and MT19937 randrange are part of that policy.
use crate::{require, Error, Result};
use serde::Deserialize;
use serde_json::{json, Number};
use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
};

const WIDTH: usize = 624;
const OFFSET: usize = 397;
const RECORD_BYTES: u64 = 4096;
const SAMPLE_LIMIT: usize = 65_536;

#[derive(Deserialize)]
struct Record {
    known: bool,
    duration: Option<Number>,
    filled: Number,
    size: Number,
    refused: bool,
}

pub(super) struct MakerCohort(Vec<Record>);

impl MakerCohort {
    pub(super) fn load(path: &Path) -> Result<Self> {
        let cohort = read_cohort(path)?;
        require(!cohort.is_empty(), "maker cohort size")?;
        Ok(Self(cohort))
    }

    pub(super) fn sample(&self, profile: &str, id: u64) -> Result<pm_oms::sim::CalibratedSample> {
        let (_, record) = self.draw(profile, id)?;
        let micros = |number: &Number| {
            if number.as_f64() == Some(0.0) {
                return Ok(0);
            }
            pm_feeds::reference_micros(&number.to_string())
                .map_err(|_| Error::Invalid("maker sample precision"))
        };
        let delay = record
            .duration
            .as_ref()
            .ok_or(Error::Invalid("maker sample duration"))?;
        let delay = delay
            .as_f64()
            .ok_or(Error::Invalid("maker sample duration"))?;
        let delay = std::time::Duration::try_from_secs_f64(delay)
            .map_err(|_| Error::Invalid("maker sample duration"))?;
        Ok(pm_oms::sim::CalibratedSample {
            recorded_size_micros: micros(&record.size)?,
            recorded_fill_micros: micros(&record.filled)?,
            delay_ms: u64::try_from(delay.as_millis())
                .map_err(|_| Error::Invalid("maker sample duration"))?,
            fractional_delay_ms: !delay.subsec_nanos().is_multiple_of(1_000_000),
            refused: record.refused,
        })
    }

    fn draw(&self, profile: &str, id: u64) -> Result<(usize, &Record)> {
        require(
            matches!(
                profile,
                "dual_mm" | "wvm" | "ask-for-approval" | "dsp-hydrogen" | "bosona-g2"
            ),
            "paper profile",
        )?;
        require(id > 0, "paper order ID")?;
        let pick = index(&format!("{profile}:{id}"), self.0.len())?;
        let sample = self
            .0
            .get(pick)
            .ok_or(Error::Invalid("maker cohort index"))?;
        Ok((pick, sample))
    }
}

fn index(seed: &str, choices: usize) -> Result<usize> {
    require((1..=SAMPLE_LIMIT).contains(&choices), "maker cohort size")?;
    let mut words = Vec::new();
    let digest = pm_codec::sha512(seed.as_bytes());
    let mut bytes = digest
        .iter()
        .rev()
        .chain(seed.as_bytes().iter().rev())
        .copied();
    while let Some(first) = bytes.next() {
        words.push(u32::from_le_bytes([
            first,
            bytes.next().unwrap_or(0),
            bytes.next().unwrap_or(0),
            bytes.next().unwrap_or(0),
        ]));
    }
    let mut state = initialize(&words)?;
    let shift = choices
        .leading_zeros()
        .saturating_sub(usize::BITS.saturating_sub(u32::BITS));
    let mut cursor = WIDTH;
    loop {
        if cursor == WIDTH {
            for slot in 0..WIDTH {
                let next = add_mod(slot, 1, WIDTH)?;
                let offset = add_mod(slot, OFFSET, WIDTH)?;
                let mixed = (get(&state, slot)? & 0x8000_0000) | (get(&state, next)? & 0x7fff_ffff);
                let correction = if mixed & 1 == 0 { 0 } else { 0x9908_b0df };
                let value = get(&state, offset)? ^ (mixed >> 1) ^ correction;
                set(&mut state, slot, value)?;
            }
            cursor = 0;
        }
        let mut r = get(&state, cursor)?;
        cursor = cursor.saturating_add(1);
        r ^= r >> 11;
        r ^= (r << 7) & 0x9d2c_5680;
        r ^= (r << 15) & 0xefc6_0000;
        r ^= r >> 18;
        let choice = usize::try_from(
            r.checked_shr(shift)
                .ok_or(Error::Invalid("maker cohort bits"))?,
        )
        .map_err(|_| Error::Invalid("maker cohort index"))?;
        if choice < choices {
            return Ok(choice);
        }
    }
}

fn get(state: &[u32], slot: usize) -> Result<u32> {
    state
        .get(slot)
        .copied()
        .ok_or(Error::Invalid("maker RNG state"))
}

fn set(state: &mut [u32], slot: usize, value: u32) -> Result<()> {
    *state
        .get_mut(slot)
        .ok_or(Error::Invalid("maker RNG state"))? = value;
    Ok(())
}

fn add_mod(slot: usize, add: usize, modulus: usize) -> Result<usize> {
    slot.saturating_add(add)
        .checked_rem(modulus)
        .ok_or(Error::Invalid("maker RNG modulus"))
}

fn initialize(words: &[u32]) -> Result<[u32; WIDTH]> {
    let mut state = [0; WIDTH];
    let mut previous = 19_650_218u32;
    for (slot, entry) in state.iter_mut().enumerate() {
        if slot > 0 {
            let i = u32::try_from(slot).map_err(|_| Error::Invalid("maker RNG slot"))?;
            previous = 1_812_433_253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(i);
        }
        *entry = previous;
    }
    let mut slot = 1usize;
    let mut key = 0;
    // The two standard MT19937 seed passes mix every slot with its predecessor.
    for (multiplier, count, use_key) in [
        (1_664_525u32, WIDTH.max(words.len()), true),
        (1_566_083_941, WIDTH.saturating_sub(1), false),
    ] {
        for _ in 0..count {
            let previous = get(&state, slot.saturating_sub(1))?;
            let value = get(&state, slot)? ^ (previous ^ (previous >> 30)).wrapping_mul(multiplier);
            let value = if use_key {
                let key_number =
                    u32::try_from(key).map_err(|_| Error::Invalid("maker RNG seed length"))?;
                value
                    .wrapping_add(get(words, key)?)
                    .wrapping_add(key_number)
            } else {
                value.wrapping_sub(
                    u32::try_from(slot).map_err(|_| Error::Invalid("maker RNG slot"))?,
                )
            };
            set(&mut state, slot, value)?;
            slot = slot.saturating_add(1);
            if slot == WIDTH {
                set(&mut state, 0, value)?;
                slot = 1;
            }
            if use_key {
                key = add_mod(key, 1, words.len())?;
            }
        }
    }
    set(&mut state, 0, 0x8000_0000)?;
    Ok(state)
}

fn read_cohort(path: &Path) -> Result<Vec<Record>> {
    let mut input = BufReader::new(std::fs::File::open(path)?);
    let mut row = Vec::new();
    let mut samples = Vec::new();
    loop {
        row.clear();
        if input
            .by_ref()
            .take(RECORD_BYTES)
            .read_until(b'\n', &mut row)?
            == 0
        {
            break;
        }
        require(row.last() == Some(&b'\n'), "maker sample row bound")?;
        let record: Record = serde_json::from_slice(&row)?;
        if record.known && record.duration.is_some() {
            require(samples.len() < SAMPLE_LIMIT, "maker cohort bound")?;
            samples.push(record);
        }
    }
    Ok(samples)
}

pub(super) fn run(path: &Path, args: &[&str]) -> Result<String> {
    let [profile, order_id] = args else {
        return Err(Error::Invalid(
            "paper-maker-draw ORDERS.jsonl PROFILE ORDER_ID",
        ));
    };
    let id: u64 = order_id
        .parse()
        .map_err(|_| Error::Invalid("paper order ID"))?;
    let cohort = MakerCohort::load(path)?;
    let (pick, sample) = cohort.draw(profile, id)?;
    Ok(serde_json::to_string(
        &json!({"sample_index":pick,"sample_count":cohort.0.len(),
        "filled":sample.filled,"size":sample.size,"duration":sample.duration,"refused":sample.refused}),
    )?)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn matches_python_string_seeded_choice_for_every_deployed_profile() {
        let orders = [1, 2, 31, 1000, 1_234_567_890];
        for (name, expected) in [
            ("dual_mm", [445, 312, 496, 587, 307]),
            ("wvm", [156, 313, 114, 117, 620]),
            ("ask-for-approval", [735, 54, 41, 748, 351]),
            ("dsp-hydrogen", [524, 39, 710, 361, 609]),
            ("bosona-g2", [655, 694, 408, 469, 177]),
        ] {
            for (order, expected) in orders.into_iter().zip(expected) {
                assert_eq!(index(&format!("{name}:{order}"), 757).unwrap(), expected);
            }
        }
    }
}
