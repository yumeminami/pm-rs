//! Exercise live opens against real files and locks. Compare snapshots
//! on refusal: checking only the error would miss destructive cleanup.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_codec::{decode_at, CorruptReason::FreshNotEmpty, HEADER_LEN, MAX_PAYLOAD, MAX_ROUND_BYTES};
use pm_journal::{self, JournalError as J, LiveBound::*, OpenError::*, *};
use std::{collections::BTreeMap, fs, io::ErrorKind::Unsupported, path::PathBuf, time::SystemTime};
const SEG: &str = "seg-00000000000000000001.pmj";
mod common;
use common::*;
fn snapshot(dir: &Dir) -> BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(&dir.0).unwrap() {
        let path = entry.unwrap().path();
        let metadata = path.metadata().unwrap();
        if metadata.is_dir() {
            assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        }
        let bytes = (!metadata.is_dir()).then(|| fs::read(&path).unwrap());
        entries.insert(path, (bytes, metadata.modified().unwrap()));
    }
    entries
}
const REFUSED: OpenError = Refused {
    segment: 0,
    offset: 0,
    reason: FreshNotEmpty,
};
#[test]
fn writer_lock_refuses_second_open() {
    let (d, w) = fresh("lock");
    let before = snapshot(&d);
    assert_eq!(open(&d).err(), Some(Locked));
    assert_eq!(snapshot(&d), before);
    drop(w);
    assert_eq!(open(&d).err(), Some(REFUSED));
    assert_eq!(snapshot(&d), before);
}
#[test]
fn open_fresh_refuses_nonempty_dir() {
    let next = "seg-00000000000000000002.pmj";
    let plain = [next, "backup", "junk.txt"].map(|name| (name, false));
    for (intruder, orphan) in plain.into_iter().chain([("junk.txt", true)]) {
        let d = dir(&format!("refuse-{intruder}-{orphan}"));
        let path = d.0.join(intruder);
        if intruder == "backup" {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, b"existing").unwrap();
        }
        if orphan {
            fs::write(d.0.join(format!("{SEG}.tmp")), b"orphan").unwrap();
        }
        let before = snapshot(&d);
        assert_eq!(open(&d).err(), Some(REFUSED));
        let mut after = snapshot(&d);
        assert!(after.remove(&d.0.join("LOCK")).is_some());
        assert_eq!(after, before);
    }
}
#[test]
fn kind_table_boundaries() {
    let (_dir, mut w) = fresh("kinds");
    for (seq, kind) in (2..).zip([1, 2, 17, 256, 259, 512, 515]) {
        assert_eq!(w.append(kind, 0, 0, b""), Ok(seq));
        assert_eq!(commit(&mut w), (seq, seq));
    }
    assert_eq!(w.append(768, 0, 0, b""), Ok(9));
    assert!(w.commit().unwrap().is_none());
    let unknown = [0, 18, 255, 260, 511, 516, 767, 769, 1023, 1025, 65535];
    let unknown = unknown.map(|k| (k, J::UnknownKind));
    let reserved = [3, 8, 1024].map(|k| (k, J::WrongKind));
    for (seq, (kind, error)) in (10..).zip(unknown.into_iter().chain(reserved)) {
        assert_eq!(w.append(kind, 0, 0, b""), Err(error));
        assert_eq!(w.append(6, 0, 0, b""), Ok(seq));
    }
}
#[test]
fn append_failure_consumes_no_seq() {
    let (_dir, mut w) = fresh("seq");
    assert_eq!(w.append(0, 0, 0, b""), Err(J::UnknownKind));
    assert_eq!(w.append(3, 0, 0, b""), Err(J::WrongKind));
    let oversized = vec![0; usize::try_from(MAX_PAYLOAD + 1).unwrap()];
    assert_eq!(w.append(6, 0, 0, &oversized), Err(J::PayloadTooBig));
    assert_eq!(w.append(6, 0, 0, b""), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    let frame_len = usize::try_from(MAX_ROUND_BYTES / 4).unwrap();
    let payload = vec![0; frame_len.checked_sub(HEADER_LEN).unwrap()];
    for seq in 3..=6 {
        assert_eq!(w.append(768, 0, 0, &payload), Ok(seq));
    }
    assert_eq!(w.append(768, 0, 0, b""), Err(J::RoundFull));
    assert!(w.commit().unwrap().is_none());
    assert_eq!(w.append(768, 0, 0, b""), Ok(7));
}
fn commit(w: &mut Writer) -> (u64, u64) {
    let p = w.commit().unwrap().unwrap();
    (p.first_seq(), p.last_seq())
}
#[test]
fn open_discards_orphan_segment_tmp() {
    let d = dir("orphan");
    let tmp = d.0.join(format!("{SEG}.tmp"));
    fs::write(&tmp, b"bad").unwrap();
    let (_, report) = open(&d).unwrap();
    assert_eq!(report, OpenReport { last_seq: Some(1) });
    assert!(!tmp.exists());
    let bytes = fs::read(d.0.join(SEG)).unwrap();
    let r = decode_at(&bytes, 0).unwrap();
    let prefix = "format_ver=1\tschema_ver=1\trun_id=7\tfirst_seq=1\tprev_segment_sha256=";
    assert_eq!(r.payload, format!("{prefix}{:064}", 0).as_bytes());
    assert_eq!((r.header.kind, r.header.seq, r.header.run_id), (1024, 1, 7));
}
#[test]
fn synced_point_only_after_sync() {
    let (d, mut w) = fresh("sync");
    let p = w.synced_point().unwrap();
    let end = || d.0.join(SEG).metadata().unwrap().len();
    let expected = || format!("RecordedSync {{ segment: 0, offset: {} }}", end());
    assert_eq!(format!("{p:?}"), expected());
    assert_eq!(w.append(768, 0, 0, b""), Ok(2));
    assert!(w.commit().unwrap().is_none());
    assert_eq!(w.synced_point(), Ok(p));
    w.append(6, 0, 0, b"").unwrap();
    assert_eq!(commit(&mut w), (2, 3));
    assert_eq!(format!("{:?}", w.synced_point().unwrap()), expected());
    w.append(6, 0, 0, b"").unwrap();
    assert_eq!(commit(&mut w), (4, 4));
    let bytes = fs::read(d.0.join(SEG)).unwrap();
    let mut offset = 0;
    for seq in [1, 2, 3, 4] {
        let r = decode_at(&bytes, offset).unwrap();
        assert_eq!(r.header.seq, seq);
        offset = offset.checked_add(r.total_len()).unwrap();
    }
    assert_eq!(offset, bytes.len());
    drop(w);
    let err = Writer::open_live(&d.0, 7, Known(p)).err();
    assert_eq!(err, Some(Io(Unsupported)));
}
