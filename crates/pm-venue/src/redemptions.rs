//! Exact Router redemption evidence, never public-result cash credits.
//! See AUTHENTICATED_REDEMPTION.md for pinned ABI, trust and route boundaries.
use crate::{
    receipts::{address, bytes, checked_receipt, integer, quantity, word, Log},
    require, Error, ReceiptEvidence, ReceiptReading, Result, EXCHANGE_V3, POSITION_MANAGER,
    PUSD_TOKEN,
};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[path = "auto_redemptions.rs"]
mod auto_redemptions;
pub(crate) use auto_redemptions::{AUTO_REDEEMER, AUTO_REDEMPTION};
const ROUTER: &str = "0x12121212006e4cd160d18e3f00711da5c3372600";
const BINARY: &str = "0x1000008dd9001b968442c1000017eae6e0da00ba";
const NEG_RISK: &str = "0x200000900045e3b6259600682756002200028933";
// Independent PyCryptodome vectors in generate_redemption_fixture.py.
const REDEEMED: &str = "0x4fd474b703f46b453536518b4cbc159dfbea6fd663233763d321a9bc8ccdf97f";
const SINGLE: &str = "0xc3d58168c5ae7397731d063d5bbf3d657854427343f4c083240f7aacaa2d0f62";
const BATCH: &str = "0x4a39dc06d4c0dbc64b70af90fd698a233a518aa5d07e595d983b8c0526c8f7fb";
const TRANSFER: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

pub struct ExpectedRedemption<'a> {
    pub wallet: [u8; 20],
    pub exchange: [u8; 20],
    pub instruments: &'a [InstrumentId],
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConvertedPosition {
    pub cash_micros: i64,
    pub instrument: [u8; 32],
    pub shares_micros: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedRedemption {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
    pub block_hash: [u8; 32],
    pub block_number: u64,
    pub cash_micros: i64,
    pub log_indices: Vec<u64>,
    pub positions: Vec<ConvertedPosition>,
    pub transaction: [u8; 32],
}
fn topic(log: &Log, index: usize) -> Result<&str> {
    log.topics
        .get(index)
        .map(String::as_str)
        .ok_or(Error::Field("redemption topic"))
}
fn data(log: &Log) -> Result<Vec<u8>> {
    hex::decode(
        log.data
            .strip_prefix("0x")
            .ok_or(Error::Field("ABI data"))?,
    )
    .map_err(|_| Error::Field("ABI data"))
}
fn module(id: [u8; 32]) -> Result<[u8; 20]> {
    require(
        id.last().is_some_and(|n| *n <= 1),
        "redemption binary outcome",
    )?;
    bytes(match id.first() {
        Some(1) => BINARY,
        Some(2) => NEG_RISK,
        _ => return Err(Error::Field("unsupported redemption module")),
    })
}
fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or(Error::Field("redemption amount overflow"))
}
fn positions(log: &Log) -> Result<Vec<([u8; 32], i64)>> {
    require(log.topics.len() == 4, "position transfer topics")?;
    let data = data(log)?;
    let (count, ids, values) = if topic(log, 0)? == SINGLE {
        require(data.len() == 64, "position transfer width")?;
        (1usize, 0usize, 1usize)
    } else {
        require(
            data.len() >= 128 && integer(word(&data, 0)?)? == 64,
            "position batch offset",
        )?;
        let count = usize::try_from(integer(word(&data, 2)?)?)
            .map_err(|_| Error::Field("position batch count"))?;
        require(count > 0 && count <= 256, "position batch bound")?;
        require(
            integer(word(&data, 1)?)?
                == i64::try_from(count.saturating_add(3).saturating_mul(32))
                    .map_err(|_| Error::Field("position batch offset"))?
                && data.len() == count.saturating_mul(2).saturating_add(4).saturating_mul(32)
                && integer(word(&data, count.saturating_add(3))?)?
                    == i64::try_from(count).map_err(|_| Error::Field("position batch count"))?,
            "position batch layout",
        )?;
        (count, 3, count.saturating_add(4))
    };
    (0..count)
        .map(|i| {
            Ok((
                word(&data, ids.saturating_add(i))?,
                integer(word(&data, values.saturating_add(i))?)?,
            ))
        })
        .collect()
}
fn normalize(
    reading: &ReceiptReading,
    tx: [u8; 32],
    expected: &ExpectedRedemption<'_>,
) -> Result<ConfirmedRedemption> {
    let (receipt, block_number, block_hash) = checked_receipt(reading, tx)?;
    if auto_redemptions::has_wallet_event(&receipt.logs, expected.wallet)? {
        return auto_redemptions::normalize(&receipt.logs, tx, block_number, block_hash, expected);
    }
    let mut redeemed = BTreeMap::new();
    let mut proceeds_by_position = BTreeMap::new();
    let mut cash = 0;
    let mut log_indices = Vec::new();
    for log in &receipt.logs {
        if ![bytes::<20>(BINARY)?, bytes::<20>(NEG_RISK)?].contains(&bytes::<20>(&log.address)?)
            || log.topics.first().map(String::as_str) != Some(REDEEMED)
        {
            continue;
        }
        require(log.topics.len() == 4, "redemption event topics")?;
        if address(topic(log, 3)?)? != expected.wallet {
            continue;
        }
        let id = bytes::<32>(topic(log, 2)?)?;
        require(
            bytes::<20>(&log.address)? == module(id)?
                && address(topic(log, 1)?)? == bytes::<20>(ROUTER)?,
            "redemption route",
        )?;
        require(
            expected.instruments.iter().any(|t| t.bytes() == id),
            "unregistered redemption position",
        )?;
        let data = data(log)?;
        require(data.len() == 64, "redemption event width")?;
        let (shares, proceeds) = (integer(word(&data, 0)?)?, integer(word(&data, 1)?)?);
        require(shares > 0 && proceeds <= shares, "redemption event amounts")?;
        let total = redeemed.entry(id).or_insert(0);
        *total = add(*total, shares)?;
        let total_cash = proceeds_by_position.entry(id).or_insert(0);
        *total_cash = add(*total_cash, proceeds)?;
        cash = add(cash, proceeds)?;
        log_indices.push(quantity(&log.log_index)?);
    }
    require(!redeemed.is_empty(), "receipt lacks account redemption")?;
    let mut outgoing = BTreeMap::new();
    let mut incoming_cash = 0;
    for log in &receipt.logs {
        let emitter = bytes::<20>(&log.address)?;
        if emitter == bytes::<20>(POSITION_MANAGER)?
            && matches!(log.topics.first().map(String::as_str), Some(SINGLE | BATCH))
        {
            let from = address(topic(log, 2)?)?;
            let to = address(topic(log, 3)?)?;
            if from != expected.wallet && to != expected.wallet {
                continue;
            }
            require(
                from == expected.wallet
                    && to != expected.wallet
                    && address(topic(log, 1)?)? == bytes::<20>(ROUTER)?,
                "unrelated account position transfer",
            )?;
            for (instrument, shares) in positions(log)? {
                require(
                    redeemed.contains_key(&instrument) && to == module(instrument)?,
                    "unrelated account position transfer",
                )?;
                let total = outgoing.entry(instrument).or_insert(0);
                *total = add(*total, shares)?;
            }
            log_indices.push(quantity(&log.log_index)?);
        } else if emitter == bytes::<20>(PUSD_TOKEN)?
            && log.topics.first().map(String::as_str) == Some(TRANSFER)
        {
            require(log.topics.len() == 3, "cash transfer topics")?;
            let (from, to) = (address(topic(log, 1)?)?, address(topic(log, 2)?)?);
            if from != expected.wallet && to != expected.wallet {
                continue;
            }
            require(
                from == [0; 20] && to == expected.wallet,
                "unrelated account cash transfer",
            )?;
            let data = data(log)?;
            require(data.len() == 32, "cash transfer width")?;
            incoming_cash = add(incoming_cash, integer(word(&data, 0)?)?)?;
            log_indices.push(quantity(&log.log_index)?);
        }
    }
    require(
        outgoing == redeemed && incoming_cash == cash,
        "redemption asset movements differ",
    )?;
    log_indices.sort_unstable();
    Ok(ConfirmedRedemption {
        automatic: false,
        transaction: tx,
        block_number,
        block_hash,
        cash_micros: cash,
        positions: redeemed
            .into_iter()
            .map(|(instrument, shares_micros)| {
                Ok(ConvertedPosition {
                    cash_micros: *proceeds_by_position
                        .get(&instrument)
                        .ok_or(Error::Field("redemption cash allocation"))?,
                    instrument,
                    shares_micros,
                })
            })
            .collect::<Result<_>>()?,
        log_indices,
    })
}
pub fn verify_redemption(
    evidence: &ReceiptEvidence,
    expected: &ExpectedRedemption<'_>,
) -> Result<ConfirmedRedemption> {
    require(
        expected.exchange == bytes::<20>(EXCHANGE_V3)?,
        "unsupported redemption exchange",
    )?;
    require(
        expected.wallet != [0; 20] && evidence.transaction != [0; 32],
        "redemption identity",
    )?;
    require(
        !expected.instruments.is_empty() && expected.instruments.len() <= 256,
        "redemption instrument bound",
    )?;
    let [a, b] = &evidence.readings;
    require(
        a.provider != b.provider && a.provider != [0; 32] && b.provider != [0; 32],
        "distinct RPC providers",
    )?;
    let first = normalize(a, evidence.transaction, expected)?;
    let second = normalize(b, evidence.transaction, expected)?;
    require(first == second, "RPC redemption disagreement")?;
    Ok(first)
}

#[cfg(test)]
#[path = "redemption_tests.rs"]
mod tests;
