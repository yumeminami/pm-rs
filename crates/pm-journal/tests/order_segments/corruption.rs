//! Rejection must leave malformed histories intact; replay checks sealed hashes.
use super::*;
use std::io::{ErrorKind, Read};

#[test]
fn corrupted_chains_are_refused_without_cut_or_manifest_changes() {
    for fault in [
        "sealed-truncate",
        "sealed-crc",
        "active-crc",
        "seq-gap",
        "hidden-frame",
        "missing",
        "extra",
        "symlink",
        "wrong-manifest",
        "bad-manifest",
        "bad-link",
        "payload",
        "duplicate-id",
        "cancel",
    ] {
        let (d, mut w) = fresh(&format!("orders-corrupt-{fault}"));
        public(&mut w, 1).unwrap();
        w.commit().unwrap();
        let payload = rows(&w)[1].2.clone();
        w.rotate_segment().unwrap();
        w.append(6, 0, 0, b"active").unwrap();
        w.commit().unwrap();
        drop(w);
        match fault {
            "sealed-truncate" => fs::File::options()
                .write(true)
                .open(segment(&d, 0))
                .unwrap()
                .set_len(50)
                .unwrap(),
            "sealed-crc" | "active-crc" => {
                let index = usize::from(fault == "active-crc");
                let mut bytes = fs::read(segment(&d, index)).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(segment(&d, index), bytes).unwrap();
            }
            "seq-gap" => tail(&d, 1, &frame(6, 6, b"gap")),
            "hidden-frame" => {
                tail(&d, 1, b"PMJ1garbage");
                tail(&d, 1, &frame(6, 6, b"hidden"));
            }
            "missing" => fs::remove_file(segment(&d, 0)).unwrap(),
            "extra" => fs::write(segment(&d, 2), b"invalid orphan").unwrap(),
            "symlink" => {
                fs::remove_file(segment(&d, 1)).unwrap();
                std::os::unix::fs::symlink(segment(&d, 0), segment(&d, 1)).unwrap();
            }
            "wrong-manifest" => fs::rename(
                d.0.join("order-chain.manifest"),
                d.0.join("fact-chain.manifest"),
            )
            .unwrap(),
            "bad-manifest" => tail_manifest(&d),
            "bad-link" => {
                let bytes = fs::read(segment(&d, 1)).unwrap();
                let first = pm_codec::decode_at(&bytes, 0).unwrap();
                let mut payload = first.payload.to_vec();
                *payload.last_mut().unwrap() = if *payload.last().unwrap() == b'0' {
                    b'1'
                } else {
                    b'0'
                };
                let mut changed = frame(3, 1024, &payload);
                changed.extend_from_slice(&bytes[first.total_len()..]);
                fs::write(segment(&d, 1), changed).unwrap();
            }
            "payload" => {
                tail(&d, 1, &frame(5, 3, b"intent_id=oops"));
                tail(&d, 1, b"PMJ1");
            }
            "duplicate-id" => tail(&d, 1, &frame(5, 3, &payload)),
            "cancel" => tail(&d, 1, &frame(5, 8, b"invalid")),
            _ => panic!("unknown fault"),
        }
        let before = snapshot(&d);
        assert!(
            Writer::open_segmented_live(&d.0, 7, LiveBound::KnownOnDisk).is_err(),
            "{fault}"
        );
        assert_eq!(snapshot(&d), before, "{fault}");
    }
}
fn tail_manifest(d: &common::Dir) {
    fs::OpenOptions::new()
        .append(true)
        .open(d.0.join("order-chain.manifest"))
        .unwrap()
        .write_all(b"extra")
        .unwrap();
}

#[test]
fn orphan_with_facts_or_a_torn_predecessor_is_not_adopted() {
    for fault in ["facts", "predecessor"] {
        let (d, mut w) = fresh(&format!("orders-orphan-{fault}"));
        w.append(6, 0, 0, b"one").unwrap();
        w.commit().unwrap();
        w.rotate_segment().unwrap();
        if fault == "facts" {
            w.append(6, 0, 0, b"unpublished").unwrap();
            w.commit().unwrap();
        }
        drop(w);
        fs::remove_file(d.0.join("order-chain.manifest")).unwrap();
        if fault == "predecessor" {
            tail(&d, 0, b"PMJ1");
        }
        let before = snapshot(&d);
        assert!(Writer::open_segmented_live(&d.0, 7, LiveBound::KnownOnDisk).is_err());
        assert_eq!(snapshot(&d), before);
    }
}

#[test]
fn replay_rechecks_sealed_hash_and_poisoned_reader_cannot_resume() {
    let (d, mut w) = fresh("orders-reader-hash");
    w.append(6, 0, 0, b"old").unwrap();
    w.commit().unwrap();
    w.rotate_segment().unwrap();
    let mut reader = w.journal_reader().unwrap();
    let mut bytes = fs::read(segment(&d, 0)).unwrap();
    let first = pm_codec::decode_at(&bytes, 0).unwrap().total_len();
    // Same length, sequence and valid CRC; only the sealed SHA reveals this change.
    bytes.truncate(first);
    bytes.extend(frame(2, 6, b"new"));
    fs::write(segment(&d, 0), bytes).unwrap();
    assert_eq!(
        reader.read_to_end(&mut Vec::new()).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        reader.read(&mut [0; 1]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn order_fact_and_legacy_openers_do_not_cross_published_formats() {
    let (d, mut w) = fresh("orders-format-isolation");
    w.rotate_segment().unwrap();
    drop(w);
    let before = snapshot(&d);
    assert!(Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).is_err());
    assert!(pm_journal::SegmentedWriter::open(&d.0, 7, LiveBound::KnownOnDisk).is_err());
    assert_eq!(snapshot(&d), before);
    let d = common::dir("facts-format-isolation");
    let (mut w, _) = pm_journal::SegmentedWriter::open(&d.0, 7, LiveBound::Fresh).unwrap();
    w.rotate().unwrap();
    drop(w);
    let before = snapshot(&d);
    assert!(Writer::open_segmented_live(&d.0, 7, LiveBound::KnownOnDisk).is_err());
    assert_eq!(snapshot(&d), before);
    assert!(matches!(
        Writer::open_segmented_live(&d.0, 7, LiveBound::Fresh),
        Err(SegmentError::Open(_))
    ));
}
