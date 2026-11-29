//! Bounded offline ingestion; preserve the existing owner's commit/retry contract.
use super::{owner::Owner, state::Event};
use crate::{require, Error, Result};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

const FILE_LIMIT: u64 = 256 * 1024 * 1024;
const LINE_LIMIT: u64 = 1_048_576;
const EVENT_LIMIT: u64 = 1_000_000;

fn visit(
    reader: &mut impl BufRead,
    mut apply: impl FnMut(Event) -> Result<()>,
) -> Result<[u8; 32]> {
    let mut hash = pm_codec::Sha256State::default();
    let mut previous: Option<(u64, u64)> = None;
    let mut count = 0u64;
    let mut bytes = 0u64;
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = reader
            .take(LINE_LIMIT.saturating_add(1))
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            require(count > 0, "paired lines empty")?;
            return Ok(hash.digest());
        }
        let size = u64::try_from(size).map_err(|_| Error::Invalid("paired line size"))?;
        bytes = super::add(bytes, size)?;
        count = super::add(count, 1)?;
        require(
            size <= LINE_LIMIT
                && line.last() == Some(&b'\n')
                && bytes <= FILE_LIMIT
                && count <= EVENT_LIMIT,
            "paired lines framing/bound",
        )?;
        let event: Event = serde_json::from_slice(&line)?;
        require(
            event.sequence > 0 && event.at_ms >= 1000,
            "paired lines sequence/time",
        )?;
        if let Some((sequence, at)) = previous {
            require(
                Some(event.sequence) == sequence.checked_add(1) && event.at_ms >= at,
                "paired lines sequence/time",
            )?;
        }
        previous = Some((event.sequence, event.at_ms));
        hash.update(&line)
            .map_err(|_| Error::Invalid("paired lines hash length"))?;
        apply(event)?;
    }
}

pub(super) fn load(dir: &Path, path: &Path) -> Result<Owner> {
    require(
        fs::symlink_metadata(path)?.is_file(),
        "paired lines regular file",
    )?;
    let mut file = fs::File::open(path)?;
    require(
        file.metadata()?.len() <= FILE_LIMIT,
        "paired lines file bound",
    )?;
    // No owner is opened before framing/schema preflight succeeds. Semantic
    // errors can still commit a prefix; normal exact retries remain authoritative.
    let expected = visit(&mut BufReader::new(&mut file), |_| Ok(()))?;
    file.seek(SeekFrom::Start(0))?;
    let mut owner = Owner::load(dir, false)?;
    let actual = visit(&mut BufReader::new(&mut file), |event| owner.apply(event))?;
    require(actual == expected, "paired lines changed during apply")?;
    Ok(owner)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    fn row(sequence: u64, at: u64) -> String {
        format!("{{\"sequence\":{sequence},\"at_ms\":{at},\"input\":{{\"kind\":\"clock\"}}}}\n")
    }
    #[test]
    fn framing_order_and_individual_bounds() {
        let good = format!("{}{}{}", row(7, 1000), row(8, 1000), row(9, 1001));
        let mut seen = Vec::new();
        assert_eq!(
            visit(&mut good.as_bytes(), |event| {
                seen.push(event.sequence);
                Ok(())
            })
            .unwrap(),
            pm_codec::sha256(good.as_bytes())
        );
        assert_eq!(seen, [7, 8, 9]);
        for bad in [
            String::new(),
            "\n".into(),
            row(0, 1000),
            row(1, 999),
            row(1, 1000).trim_end().into(),
            format!("{}{}", row(1, 1000), row(3, 1000)),
            format!("{}{}", row(1, 1001), row(2, 1000)),
            format!("{}{}", row(1, 1000), row(1, 1000)),
            " ".repeat(1_048_577),
        ] {
            assert!(visit(&mut bad.as_bytes(), |_| Ok(())).is_err());
        }
    }
    #[test]
    fn malformed_preflight_does_not_open_or_create_journal() {
        let root = std::env::temp_dir().join(format!("pm-lines-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let file = root.join("events.jsonl");
        fs::write(&file, format!("{}{{bad}}\n", row(1, 1000))).unwrap();
        assert!(load(&root.join("absent"), &file).is_err());
        assert!(!root.join("absent").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn streamed_and_direct_owners_match_and_retry_archived_inputs() {
        let root = std::env::temp_dir().join(format!("pm-lines-owner-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let file = root.join("events.jsonl");
        let events = (1..=4100)
            .map(|sequence| Event {
                sequence,
                at_ms: 1_000_000,
                input: super::super::state::Input::Clock,
            })
            .collect::<Vec<_>>();
        let mut bytes = Vec::new();
        for event in &events {
            serde_json::to_writer(&mut bytes, event).unwrap();
            bytes.push(b'\n');
        }
        fs::write(&file, bytes).unwrap();
        let config = super::super::tests::config();
        let dir = root.join("lines");
        drop(Owner::init(&dir, config.clone()).unwrap());
        let streamed = load(&dir, &file).unwrap();
        let digest = streamed.state.digest().unwrap();
        let mut direct = Owner::init(&root.join("direct"), config).unwrap();
        for event in events {
            direct.apply(event).unwrap();
        }
        assert_eq!(direct.state.digest().unwrap(), digest);
        drop(streamed);
        assert_eq!(load(&dir, &file).unwrap().state.digest().unwrap(), digest);
        assert_eq!(
            Owner::load(&dir, true).unwrap().state.digest().unwrap(),
            digest
        );
        drop(direct);
        fs::remove_dir_all(root).unwrap();
    }
}
