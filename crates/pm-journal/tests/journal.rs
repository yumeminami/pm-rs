//! Exercise live opens against real files and locks. Compare snapshots
//! on refusal: checking only the error would miss destructive cleanup.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_codec::{
    decode_at, encode_record, CorruptReason::FreshNotEmpty, HeaderFields, HEADER_LEN, MAX_PAYLOAD,
    MAX_ROUND_BYTES,
};
use pm_journal::{self, JournalError as J, OpenError::*, *};
use std::fs;
mod common;
use common::*;
#[path = "common/reopen.rs"]
mod reopen_helpers;
use reopen_helpers::*;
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
    let p = w.synced_point().unwrap();
    refused(&d, p, Locked);
    drop(w);
    assert_eq!(open(&d).err(), Some(REFUSED));
    assert_eq!(snapshot(&d), before);
    let (w, _) = reopen(&d, p).unwrap();
    tail(&d, b"torn");
    refused(&d, p, Locked);
    drop(w);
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
fn open_refuses_symlinked_lock() {
    let (outside, p) = recorded("lock-outside");
    let target = outside.0.join("target");
    let d = dir("symlink-lock");
    let lock = d.0.join("LOCK");
    std::os::unix::fs::symlink(&target, &lock).unwrap();
    for bound in [
        LiveBound::Fresh,
        LiveBound::Known(p),
        LiveBound::KnownOnDisk,
    ] {
        let error = Writer::open_live(&d.0, 7, bound).err();
        assert_eq!(error, Some(UnknownEntry("LOCK".into())));
        assert!(!target.exists());
        assert_eq!(fs::read_link(&lock).unwrap(), target);
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    for bound in [
        LiveBound::Fresh,
        LiveBound::Known(p),
        LiveBound::KnownOnDisk,
    ] {
        let error = Writer::open_live(&d.0, 7, bound).err();
        assert_eq!(error, Some(UnknownEntry("LOCK".into())));
        assert_eq!(fs::read_dir(&lock).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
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
    let (d, mut w) = fresh("seq");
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
    for seq in 7..=9 {
        assert_eq!(w.append(768, 0, 0, &payload), Ok(seq));
    }
    let shorter = payload
        .get(..payload.len().checked_sub(43).unwrap())
        .unwrap();
    assert_eq!(w.append(768, 0, 0, shorter), Ok(10));
    assert_eq!(w.append(768, 0, 0, b""), Err(J::RoundFull));
    assert!(w.commit().unwrap().is_none());
    assert_eq!(w.append(768, 0, 0, b""), Ok(11));
    assert!(w.commit().unwrap().is_none());
    let p = w.synced_point().unwrap();
    drop(w);
    let (mut w, report) = reopen(&d, p).unwrap();
    assert_eq!(report.last_seq, Some(11));
    assert_eq!(w.append(6, 0, 0, b""), Ok(12));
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
    assert_eq!(
        report,
        OpenReport {
            last_seq: Some(1),
            cut: None,
            dropped_torn: None,
        }
    );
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
    let (w, report) = reopen(&d, p).unwrap();
    assert_eq!(report.last_seq, Some(4));
    assert_eq!(format!("{:?}", w.synced_point().unwrap()), expected());
}
#[test]
fn operator_ack_rejects_blank_note() {
    assert_eq!(OperatorAck::new("  \t ").err(), Some(EmptyOperatorNote));
    for n in ["x\r", "\nx", "x\tx", "x\0", "x\u{1b}", "x\u{7f}", "x\u{85}"] {
        assert_eq!(OperatorAck::new(n).err(), Some(BadOperatorNote));
    }
    let limit = "é".repeat(256);
    assert!(OperatorAck::new(&limit).is_ok());
    let over_limit = limit + "x";
    assert_eq!(OperatorAck::new(&over_limit).err(), Some(BadOperatorNote));
}
#[test]
fn open_p9a_refuses_tail_untouched() {
    for (kind, bytes) in [(CutKind::Torn, b"bad"), (CutKind::Zero, b"\0\0\0")] {
        let (d, p) = recorded("tail");
        let at = d.0.join(SEG).metadata().unwrap().len();
        tail(&d, bytes);
        refused(
            &d,
            p,
            TailNeedsRecovery {
                kind,
                segment: 0,
                at,
                len: 3,
            },
        );
    }
}
fn frame(seq: u64, kind: u16, first: u64, hash: u8, payload_run: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let h = HeaderFields {
        seq,
        kind,
        schema_ver: 1,
        run_id: 7,
        utc_ns: 0,
        mono_ns: 0,
    };
    let payload = format!(
        "format_ver=1\tschema_ver=1\trun_id={payload_run}\tfirst_seq={first}\tprev_segment_sha256={hash:064x}"
    );
    encode_record(&h, payload.as_bytes(), &mut bytes).unwrap();
    bytes
}
#[test]
fn open_lone_nongenesis_segment_refused() {
    for (name, bytes) in [
        (TWO, frame(1, 1024, 1, 0, 7)),
        (SEG, frame(1, 6, 1, 0, 7)),
        (SEG, frame(1, 1024, 2, 0, 7)),
        (SEG, frame(2, 1024, 1, 0, 7)),
        (SEG, frame(1, 1024, 1, 1, 7)),
        (SEG, vec![]),
        (SEG, b"PMJ1".to_vec()),
    ] {
        let (d, p) = recorded("genesis");
        fs::remove_file(d.0.join(SEG)).unwrap();
        fs::write(d.0.join(name), bytes).unwrap();
        fs::write(d.0.join(TMP), b"keep").unwrap();
        refused(&d, p, NonGenesisSegment);
    }
}
#[test]
fn open_unknown_entry_refused() {
    for name in ["junk.txt", "seg-1.pmj", "backup"] {
        let (d, p) = recorded("stray");
        fs::write(d.0.join(TMP), b"keep").unwrap();
        fs::write(d.0.join(name), []).unwrap();
        refused(&d, p, UnknownEntry(name.into()));
    }
}
#[test]
fn open_unknown_entry_refused_impostors() {
    let outside = dir("backup-target");
    for name in ["backup", TWO, TMP] {
        let (d, p) = recorded("impostor");
        let path = d.0.join(name);
        if name == "backup" {
            std::os::unix::fs::symlink(&outside.0, path).unwrap();
        } else {
            fs::create_dir(path).unwrap();
        }
        refused(&d, p, UnknownEntry(name.into()));
    }
}
#[test]
fn open_refuses_multi_segment_until_chain() {
    let (d, p) = recorded("multi");
    let mut bytes = frame(2, 1024, 2, 0, 7);
    bytes.extend(b"torn");
    fs::write(d.0.join(TWO), bytes).unwrap();
    fs::write(d.0.join(TMP), b"keep").unwrap();
    refused(&d, p, MultiSegment);
}
#[test]
fn open_segment_tmp_link_window() {
    let (d, p) = recorded("link");
    fs::hard_link(d.0.join(SEG), d.0.join(TMP)).unwrap();
    let before = fs::read(d.0.join(SEG)).unwrap();
    let (mut w, _) = reopen(&d, p).unwrap();
    assert_eq!(fs::read(d.0.join(SEG)).unwrap(), before);
    assert!(!d.0.join(TMP).exists());
    assert_eq!(w.append(6, 0, 0, b""), Ok(2));
    assert!(w.commit().unwrap().is_some());
}

#[test]
fn synced_point_after_reopen_is_clean_end() {
    let (d, mut w) = fresh("reopen");
    let path = d.0.join(SEG);
    let old_end = path.metadata().unwrap().len();
    let stale = w.synced_point().unwrap();
    w.append(768, 0, 0, b"").unwrap();
    assert!(w.commit().unwrap().is_none());
    drop(w);
    let (mut w, report) = reopen(&d, stale).unwrap();
    assert_eq!(report.last_seq, Some(2));
    let point = w.synced_point().unwrap();
    let end = path.metadata().unwrap().len();
    assert_eq!(
        format!("{point:?}"),
        format!("RecordedSync {{ segment: 0, offset: {end} }}")
    );
    w.append(768, 0, 0, b"").unwrap();
    assert!(w.commit().unwrap().is_none());
    assert_eq!(w.synced_point(), Ok(point));
    drop(w);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(old_end)
        .unwrap();
    refused(
        &d,
        point,
        Refused {
            segment: 0,
            offset: old_end,
            reason: pm_codec::CorruptReason::DurableDamage,
        },
    );
}
#[test]
fn known_without_segment_refuses_durable_damage() {
    let (d, p) = recorded("missing");
    fs::remove_file(d.0.join(SEG)).unwrap();
    let check = || {
        refused(
            &d,
            p,
            Refused {
                segment: 0,
                offset: 0,
                reason: pm_codec::CorruptReason::DurableDamage,
            },
        )
    };
    check();
    fs::write(d.0.join(TMP), b"keep").unwrap();
    check();
}

#[test]
fn known_cleans_segment_temporaries_before_tail_refusal() {
    let (d, p) = recorded("tmp-tail");
    let backup = d.0.join("backup");
    fs::create_dir(&backup).unwrap();
    let evidence = backup.join("evidence.tmp");
    fs::write(&evidence, b"preserve").unwrap();
    let temps = [d.0.join(TMP), d.0.join(format!("{TWO}.tmp"))];
    for path in &temps {
        fs::write(path, b"orphan").unwrap();
    }
    tail(&d, b"torn");
    assert!(matches!(
        reopen(&d, p),
        Err(TailNeedsRecovery {
            kind: CutKind::Torn,
            ..
        })
    ));
    assert!(temps.iter().all(|path| !path.exists()));
    assert_eq!(fs::read(evidence).unwrap(), b"preserve");
}

#[test]
fn open_genesis_payload_run_id_mismatch() {
    let (d, p) = recorded("payload-run");
    fs::write(d.0.join(SEG), frame(1, 1024, 1, 0, 8)).unwrap();
    refused(&d, p, NonGenesisSegment);
    let d = dir("payload-run-match");
    let (w, _) = Writer::open_live(&d.0, 8, LiveBound::Fresh).unwrap();
    let p = w.synced_point().unwrap();
    drop(w);
    assert!(Writer::open_live(&d.0, 8, LiveBound::Known(p)).is_ok());
}
#[test]
fn known_refused_passthrough_seqgap_tailtoolong() {
    use pm_codec::CorruptReason::{SeqGap, TailTooLong};
    for (bytes, reason) in [
        (frame(99, 6, 1, 0, 7), SeqGap),
        (
            vec![0; usize::try_from(MAX_ROUND_BYTES + 1).unwrap()],
            TailTooLong,
        ),
    ] {
        let (d, p) = recorded("classify-refusal");
        let offset = d.0.join(SEG).metadata().unwrap().len();
        tail(&d, &bytes);
        refused(
            &d,
            p,
            Refused {
                segment: 0,
                offset,
                reason,
            },
        );
    }
}

#[expect(
    clippy::disallowed_types,
    reason = "Re-execute this integration test in a second process."
)]
fn run_child(test: &str, mode: &str, dir: &Dir) {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(mode, &dir.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "Read the child directory and exit the re-executed test process."
)]
fn known_on_disk_second_process_reopens_and_appends() {
    const MODE: &str = "PM_JOURNAL_TEST_CHILD_APPEND_DIR";
    if let Some(dir) = std::env::var_os(MODE) {
        let path = std::path::Path::new(&dir);
        let (mut w, report) = Writer::open_live(path, 7, LiveBound::KnownOnDisk).unwrap();
        assert_eq!(report.last_seq, Some(2));
        let end = path.join(SEG).metadata().unwrap().len();
        assert_eq!(
            format!("{:?}", w.synced_point().unwrap()),
            format!("RecordedSync {{ segment: 0, offset: {end} }}")
        );
        assert_eq!(w.append(6, 0, 0, b"child"), Ok(3));
        assert_eq!(commit(&mut w), (3, 3));
        std::process::exit(0);
    }
    let (d, mut w) = fresh("disk-append");
    assert_eq!(w.append(6, 0, 0, b"parent"), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    drop(w);
    run_child("known_on_disk_second_process_reopens_and_appends", MODE, &d);
    let (mut w, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(report.last_seq, Some(3));
    assert_eq!(w.append(6, 0, 0, b"parent again"), Ok(4));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "Read the child directory and exit the re-executed test process."
)]
fn known_on_disk_lock_held_by_live_process_refused() {
    const MODE: &str = "PM_JOURNAL_TEST_CHILD_LOCK_DIR";
    if let Some(dir) = std::env::var_os(MODE) {
        let result = Writer::open_live(std::path::Path::new(&dir), 7, LiveBound::KnownOnDisk);
        assert_eq!(result.err(), Some(Locked));
        std::process::exit(0);
    }
    let (d, w) = fresh("disk-lock");
    let before = snapshot(&d);
    run_child("known_on_disk_lock_held_by_live_process_refused", MODE, &d);
    assert_eq!(snapshot(&d), before);
    drop(w);
}

#[test]
fn known_on_disk_refuses_zero_crc_and_missing_segment() {
    fn check(d: &Dir, offset: u64) {
        let before = snapshot(d);
        let err = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).err();
        assert_eq!(
            err,
            Some(Refused {
                segment: 0,
                offset,
                reason: pm_codec::CorruptReason::DurableDamage
            })
        );
        assert_eq!(snapshot(d), before);
    }
    for suffix in [&[0; 3][..], &[0; 64][..]] {
        let (d, w) = fresh("disk-tail");
        drop(w);
        let at = d.0.join(SEG).metadata().unwrap().len();
        tail(&d, suffix);
        check(&d, at);
    }
    let (d, mut w) = fresh("disk-crc");
    let path = d.0.join(SEG);
    let at = path.metadata().unwrap().len();
    assert_eq!(w.append(6, 0, 0, b"user"), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    drop(w);
    let mut bytes = fs::read(&path).unwrap();
    let crc = usize::try_from(at.checked_add(8).unwrap()).unwrap();
    *bytes.get_mut(crc).unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    check(&d, at);

    fs::remove_file(path).unwrap();
    fs::write(d.0.join(TMP), b"orphan").unwrap();
    check(&d, 0);
}

#[test]
fn known_on_disk_drops_partial_frame() {
    for len in [3, HEADER_LEN + 1] {
        let (d, mut w) = fresh("disk-partial");
        w.append(6, 0, 0, b"kept").unwrap();
        assert_eq!(commit(&mut w), (2, 2));
        let point = w.synced_point().unwrap();
        drop(w);
        let path = d.0.join(SEG);
        let kept = fs::read(&path).unwrap();
        let at = path.metadata().unwrap().len();
        let next = frame(3, 6, 1, 0, 7);
        let partial = next.get(..len).unwrap();
        assert!(matches!(
            decode_at(partial, 0),
            Err(pm_codec::DecodeError::Short)
        ));
        tail(&d, partial);
        fs::write(d.0.join(TMP), b"orphan").unwrap();
        let (mut w, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
        assert_eq!(
            report.dropped_torn,
            Some(DroppedTorn {
                at,
                len: len.try_into().unwrap()
            })
        );
        assert_eq!(report.cut, None);
        assert_eq!(report.last_seq, Some(2));
        assert_eq!(w.synced_point(), Ok(point));
        assert!(!d.0.join(TMP).exists());
        assert_eq!(fs::read(path).unwrap(), kept);
        assert!(!d.0.join("backup").exists());
        assert_eq!(w.append(6, 0, 0, b"next"), Ok(3));
        assert_eq!(commit(&mut w), (3, 3));
        drop(w);
        let (_, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
        assert_eq!(report.last_seq, Some(3));
        assert_eq!(report.dropped_torn, None);
    }
}

#[test]
fn known_on_disk_refuses_short_or_zero_region_before_valid_frame() {
    // The first header claims a payload larger than the remaining segment.
    let mut short = frame(2, 6, 1, 0, 7);
    short.truncate(HEADER_LEN);
    *short.get_mut(5).unwrap() = 16; // Add 4096 to the little-endian payload length.
    for region in [short, vec![0; 64]] {
        let (d, w) = fresh("disk-mid");
        drop(w);
        tail(&d, &region);
        // Even a checksum-valid frame with a stale sequence prevents a drop.
        tail(&d, &frame(1, 6, 1, 0, 7));
        fs::write(d.0.join(TMP), b"orphan").unwrap();
        let path = d.0.join(SEG);
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk),
            Err(Refused {
                reason: pm_codec::CorruptReason::DurableDamage,
                ..
            })
        ));
        assert!(!d.0.join(TMP).exists());
        assert_eq!(fs::read(path).unwrap(), before);
    }
}
