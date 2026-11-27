//! Exercise live opens against real files and locks. Compare snapshots
//! on refusal: checking only the error would miss destructive cleanup.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_codec::{decode_at, CorruptReason::FreshNotEmpty, HEADER_LEN, MAX_ROUND_BYTES};
use pm_journal::{LiveBound::*, OpenError::*, *};
use std::{collections::BTreeSet, fs, io::ErrorKind::Unsupported, path::PathBuf};
const SEG: &str = "seg-00000000000000000001.pmj";
fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pmj-{}-{tag}", std::process::id()));
    fs::create_dir(&d).unwrap();
    d
}
#[test]
fn writer_lock_refuses_second_open() {
    let d = dir("lock");
    let open = || Writer::open_live(&d, 7, Fresh);
    let w = open().unwrap().0;
    let snapshot = || {
        let entries = fs::read_dir(&d).unwrap();
        let names: BTreeSet<_> = entries.map(|e| e.unwrap().file_name()).collect();
        let m = d.join(SEG).metadata().unwrap();
        let bytes = fs::read(d.join(SEG)).unwrap();
        (names, bytes, m.len(), m.modified().unwrap())
    };
    let before = snapshot();
    assert_eq!(open().err(), Some(Locked));
    assert_eq!(snapshot(), before);
    drop(w);
    let expected = Refused {
        segment: 0,
        offset: 0,
        reason: FreshNotEmpty,
    };
    assert_eq!(open().err(), Some(expected));
    assert_eq!(snapshot(), before);
}
#[test]
fn append_failure_consumes_no_seq() {
    let mut w = Writer::open_live(&dir("seq"), 7, Fresh).unwrap().0;
    assert_eq!(w.append(0, 0, 0, b""), Err(JournalError::UnknownKind));
    assert_eq!(w.append(3, 0, 0, b""), Err(JournalError::WrongKind));
    assert_eq!(w.append(6, 0, 0, b""), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    let frame_len = usize::try_from(MAX_ROUND_BYTES / 4).unwrap();
    let payload = vec![0; frame_len.checked_sub(HEADER_LEN).unwrap()];
    for seq in 3..=6 {
        assert_eq!(w.append(768, 0, 0, &payload), Ok(seq));
    }
    assert_eq!(w.append(768, 0, 0, b""), Err(JournalError::RoundFull));
    assert!(w.commit().unwrap().is_none());
    assert_eq!(w.append(768, 0, 0, b""), Ok(7));
}
fn commit(w: &mut Writer) -> (u64, u64) {
    let p = w.commit().unwrap().unwrap();
    (p.first_seq(), p.last_seq())
}
#[test]
fn operator_ack_rejects_blank_note() {
    assert_eq!(OperatorAck::new("  \t ").err(), Some(EmptyOperatorNote));
    for n in ["x\r", "\nx", "x\tx"] {
        assert_eq!(OperatorAck::new(n).err(), Some(BadOperatorNote));
    }
}
#[test]
fn open_discards_orphan_segment_tmp() {
    let d = dir("orphan");
    let tmp = d.join(format!("{SEG}.tmp"));
    fs::write(&tmp, b"bad").unwrap();
    let (_, report) = Writer::open_live(&d, 7, Fresh).unwrap();
    assert_eq!(report, OpenReport { last_seq: Some(1) });
    assert!(!tmp.exists());
    let bytes = fs::read(d.join(SEG)).unwrap();
    let r = decode_at(&bytes, 0).unwrap();
    let prefix = "format_ver=1\tschema_ver=1\trun_id=7\tfirst_seq=1\tprev_segment_sha256=";
    assert_eq!(r.payload, format!("{prefix}{:064}", 0).as_bytes());
    assert_eq!((r.header.kind, r.header.seq, r.header.run_id), (1024, 1, 7));
}
#[test]
fn synced_point_only_after_sync() {
    let d = dir("sync");
    let mut w = Writer::open_live(&d, 7, Fresh).unwrap().0;
    let p = w.synced_point().unwrap();
    let end = || d.join(SEG).metadata().unwrap().len();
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
    let bytes = fs::read(d.join(SEG)).unwrap();
    let mut offset = 0;
    for seq in [1, 2, 3, 4] {
        let r = decode_at(&bytes, offset).unwrap();
        assert_eq!(r.header.seq, seq);
        offset = offset.checked_add(r.total_len()).unwrap();
    }
    assert_eq!(offset, bytes.len());
    drop(w);
    let err = Writer::open_live(&d, 7, Known(p)).err();
    assert_eq!(err, Some(Io(Unsupported)));
}
