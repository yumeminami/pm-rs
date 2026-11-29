//! Independent frame expectations, canonical metadata and nondestructive refusal.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]
use super::*;
use crate::common;
use std::io::Write;
const MANIFEST: &str = "fact-chain.manifest";

#[test]
fn order_rotation_overflow_and_capacity_fail_before_publication() {
    for last in [u64::MAX - 1, u64::MAX] {
        let dir = common::dir(&format!("order-sequence-bound-{last}"));
        let (mut w, _) = Writer::open_segmented_live(&dir.0, 7, LiveBound::Fresh).unwrap();
        let original = fs::read(dir.0.join(segment_name(0).unwrap())).unwrap();
        // Force arithmetic limits without creating an impossible-sized history.
        w.last_seq = last;
        w.end = SEGMENT_LIMIT;
        assert_eq!(w.append(6, 0, 0, b"new"), Err(JournalError::SeqExhausted));
        assert!(w.round.is_empty() && !w.poisoned);
        assert!(!dir.0.join(Mode::Orders.manifest()).exists());
        assert_eq!(
            fs::read(dir.0.join(segment_name(0).unwrap())).unwrap(),
            original
        );
    }
    let dir = common::dir("order-segment-capacity");
    let (mut w, _) = Writer::open_segmented_live(&dir.0, 7, LiveBound::Fresh).unwrap();
    w.chain.as_mut().unwrap().seals.resize(
        SEGMENT_COUNT - 1,
        Seal {
            bytes: 1,
            last_seq: 1,
            hash: [0; 32],
        },
    );
    w.end = SEGMENT_LIMIT;
    assert_eq!(
        w.append(6, 0, 0, b"new"),
        Err(JournalError::Segment("segment capacity"))
    );
    assert!(w.round.is_empty() && !w.poisoned);
    assert!(!dir.0.join(Mode::Orders.manifest()).exists());
}

#[test]
fn failed_order_publication_poisons_every_typed_append_and_commit() {
    let dir = common::dir("order-publication-poison");
    let (mut w, _) = Writer::open_segmented_live(&dir.0, 7, LiveBound::Fresh).unwrap();
    fs::create_dir(
        dir.0
            .join(Mode::Orders.manifest())
            .with_added_extension("tmp"),
    )
    .unwrap();
    assert!(w.rotate_segment().is_err());
    let (prepared, reservation) = crate::writer::fixtures::prepared(1);
    assert_eq!(
        w.append_prepared(0, 0, prepared, &reservation).err(),
        Some(JournalError::Poisoned)
    );
    let cancel = crate::Cancel::new(crate::Target::OrderHash([1; 32]), None).unwrap();
    assert_eq!(
        w.append_cancel(0, 0, cancel).err(),
        Some(JournalError::Poisoned)
    );
    assert_eq!(w.commit().err(), Some(JournalError::Poisoned));
    assert!(w.journal_reader().is_err());
}

fn fresh(tag: &str) -> (common::Dir, SegmentedWriter) {
    let dir = common::dir(tag);
    let (mut log, _) = SegmentedWriter::open(&dir.0, 7, LiveBound::Fresh).unwrap();
    log.commit(13, 0, 0, b"one").unwrap();
    (dir, log)
}
fn reopen(dir: &common::Dir) -> Result<(SegmentedWriter, OpenReport)> {
    SegmentedWriter::open(&dir.0, 7, LiveBound::KnownOnDisk)
}
#[test]
fn fact_archive_is_read_only_and_excludes_writers() {
    use std::io::Read;
    let (dir, mut log) = fresh("fact-archive");
    log.rotate().unwrap();
    log.commit(260, 1, 2, b"capture").unwrap();
    assert!(FactArchive::open(&dir.0, 7).is_err());
    let expected = (0..log.segment_count())
        .flat_map(|i| log.read_segment(i).unwrap())
        .collect::<Vec<_>>();
    drop(log);
    let archive = FactArchive::open(&dir.0, 7).unwrap();
    assert_eq!(archive.segment_count(), 2);
    let mut bytes = Vec::new();
    archive.reader().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, expected);
    assert!(FactArchive::open(&dir.0, 7).is_ok());
    assert!(reopen(&dir).is_err());
    drop(archive);
    let tail = dir.0.join(segment_name(1).unwrap());
    let mut damaged = fs::read(&tail).unwrap();
    damaged.push(b'X');
    fs::write(&tail, &damaged).unwrap();
    assert!(FactArchive::open(&dir.0, 7).is_err());
    assert_eq!(fs::read(&tail).unwrap(), damaged);
    fs::remove_file(dir.0.join("LOCK")).unwrap();
    assert!(FactArchive::open(&dir.0, 7).is_err());
    assert!(!dir.0.join("LOCK").exists());
}
fn facts(log: &SegmentedWriter) -> Vec<Vec<u8>> {
    let mut seq = 0;
    let mut result = Vec::new();
    for index in 0..log.segment_count() {
        let bytes = log.read_segment(index).unwrap();
        let mut tail = bytes.as_slice();
        while !tail.is_empty() {
            let r = pm_codec::decode_at(tail, 0).unwrap();
            seq += 1;
            assert_eq!(r.header.seq, seq);
            if r.header.kind == 13 {
                result.push(r.payload.to_vec());
            }
            tail = &tail[r.total_len()..];
        }
    }
    result
}
#[test]
fn legacy_migration_preserves_bytes_and_reopens_consecutive_chain() {
    let (dir, mut log) = fresh("chain-legacy");
    let before = log.read_segment(0).unwrap();
    assert!(!dir.0.join(MANIFEST).exists());
    assert_eq!(
        reopen(&dir).err(),
        Some(SegmentError::Open(OpenError::Locked))
    );
    for text in [b"two".as_slice(), b"three"] {
        log.rotate().unwrap();
        log.commit(13, 0, 0, text).unwrap();
    }
    assert_eq!(log.read_segment(0).unwrap(), before);
    assert_eq!(log.segment_count(), 3);
    assert_eq!(
        log.byte_len().unwrap(),
        (0..3)
            .map(|i| u64::try_from(log.read_segment(i).unwrap().len()).unwrap())
            .sum()
    );
    let expected = facts(&log);
    assert_eq!(
        expected,
        vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
    );
    drop(log);
    let (mut log, _) = reopen(&dir).unwrap();
    assert_eq!(facts(&log), expected);
    log.commit(13, 0, 0, b"four").unwrap();
    assert_eq!(facts(&log).last().unwrap(), b"four");
    drop(log);
    assert!(Writer::open_live(&dir.0, 7, LiveBound::KnownOnDisk).is_err());
}
#[test]
fn rejected_kinds_and_failed_publication_cannot_continue_writing() {
    let (dir, mut log) = fresh("chain-poison");
    let before = log.read_segment(0).unwrap();
    for kind in [3, 8, 768, 1024, 65535] {
        assert!(log.commit(kind, 0, 0, b"bad").is_err());
    }
    assert_eq!(log.read_segment(0).unwrap(), before);
    fs::create_dir(dir.0.join(MANIFEST).with_added_extension("tmp")).unwrap();
    assert!(log.rotate().is_err());
    assert_eq!(
        log.commit(13, 0, 0, b"later").err(),
        Some(SegmentError::Journal(JournalError::Poisoned))
    );
    assert_eq!(log.read_segment(0).unwrap(), before);
}
#[test]
fn corrupt_missing_and_foreign_chain_bytes_are_preserved_and_refused() {
    for mode in [
        "sealed", "tail", "manifest", "missing", "foreign", "symlink", "private",
    ] {
        let (dir, mut log) = fresh(&format!("chain-damage-{mode}"));
        log.rotate().unwrap();
        log.commit(13, 0, 0, b"two").unwrap();
        let first = dir.0.join(segment_name(0).unwrap());
        let tail = dir.0.join(segment_name(1).unwrap());
        drop(log);
        let changed = match mode {
            "sealed" => {
                let file = File::options().write(true).open(&first).unwrap();
                file.set_len(fs::metadata(&first).unwrap().len() - 47)
                    .unwrap();
                first.clone()
            }
            "tail" => {
                File::options()
                    .append(true)
                    .open(&tail)
                    .unwrap()
                    .write_all(b"PMJ")
                    .unwrap();
                tail.clone()
            }
            "manifest" => {
                fs::write(dir.0.join(MANIFEST), b"PMJ-FACT-CHAIN\t1\n").unwrap();
                dir.0.join(MANIFEST)
            }
            "missing" => {
                fs::remove_file(&first).unwrap();
                tail.clone()
            }
            "foreign" => {
                let file = dir.0.join("alien");
                fs::write(&file, b"keep").unwrap();
                file
            }
            "symlink" => {
                fs::rename(&tail, dir.0.join("target")).unwrap();
                std::os::unix::fs::symlink(dir.0.join("target"), &tail).unwrap();
                tail.clone()
            }
            "private" => {
                let bytes = fs::read(&tail).unwrap();
                let frame = pm_codec::decode_at(&bytes, 0).unwrap();
                let mut extra = Vec::new();
                pm_codec::encode_record(
                    &header(7, frame.header.seq + 2, 3, 0, 0),
                    b"private",
                    &mut extra,
                )
                .unwrap();
                File::options()
                    .append(true)
                    .open(&tail)
                    .unwrap()
                    .write_all(&extra)
                    .unwrap();
                tail.clone()
            }
            _ => panic!("unknown fixture"),
        };
        let before = fs::read(&changed).unwrap();
        assert!(reopen(&dir).is_err(), "{mode}");
        assert_eq!(fs::read(&changed).unwrap(), before, "{mode}");
    }
}
#[test]
fn only_an_empty_exactly_linked_orphan_can_be_adopted() {
    for extra in [false, true] {
        let (dir, log) = fresh(&format!("chain-orphan-{extra}"));
        let bytes = log.read_segment(0).unwrap();
        let previous = format::inspect(&bytes, 7, None).unwrap();
        let mut next = start(7, previous.last_seq + 1, previous.hash).unwrap();
        if extra {
            pm_codec::encode_record(
                &header(7, previous.last_seq + 2, 13, 0, 0),
                b"unpublished",
                &mut next,
            )
            .unwrap();
        }
        drop(log);
        fs::write(dir.0.join(segment_name(1).unwrap()), &next).unwrap();
        if extra {
            assert!(reopen(&dir).is_err());
        } else {
            let (log, _) = reopen(&dir).unwrap();
            assert_eq!(log.segment_count(), 2);
            assert_eq!(facts(&log), vec![b"one".to_vec()]);
        }
        assert_eq!(
            fs::read(dir.0.join(segment_name(1).unwrap())).unwrap(),
            next
        );
    }
}
#[test]
fn canonical_manifest_detects_byte_changes_and_noncanonical_rows() {
    let seal = Seal {
        bytes: 200,
        last_seq: 3,
        hash: [7; 32],
    };
    let bytes = format::manifest(std::slice::from_ref(&seal), Mode::Fact).unwrap();
    assert_eq!(
        format::parse_manifest(&bytes, Mode::Fact).unwrap(),
        vec![seal]
    );
    for offset in 0..bytes.len() {
        let mut bad = bytes.clone();
        bad[offset] ^= 1;
        assert!(format::parse_manifest(&bad, Mode::Fact).is_err());
    }
    let body = "PMJ-FACT-CHAIN\t1\n0200\t3\t".to_owned() + &"07".repeat(32) + "\n";
    let text = format!(
        "{body}sha256\t{}\n",
        crate::records::hex(&pm_codec::sha256(body.as_bytes()))
    );
    assert!(format::parse_manifest(text.as_bytes(), Mode::Fact).is_err());
}
