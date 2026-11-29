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
    for (seq, kind) in (2..).zip([1, 2, 17, 256, 259, 260, 512, 515]) {
        assert_eq!(w.append(kind, 0, 0, b""), Ok(seq));
        assert_eq!(commit(&mut w), (seq, seq));
    }
    assert_eq!(w.append(768, 0, 0, b""), Ok(10));
    assert!(w.commit().unwrap().is_none());
    let unknown = [0, 18, 255, 261, 511, 516, 767, 769, 1023, 1025, 65535];
    let unknown = unknown.map(|k| (k, J::UnknownKind));
    let reserved = [3, 8, 1024].map(|k| (k, J::WrongKind));
    for (seq, (kind, error)) in (11..).zip(unknown.into_iter().chain(reserved)) {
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
#[test]
fn open_discards_orphan_segment_tmp() {
    let d = dir("orphan");
    let tmp = d.0.join(format!("{SEG}.tmp"));
    fs::write(&tmp, b"bad").unwrap();
    let (_, report) = open(&d).unwrap();
    assert_eq!(
        report,
        OpenReport {
            placement_hold: None,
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
    for name in ["junk.txt", "seg-1.pmj", "backup", "evidence"] {
        let (d, p) = recorded("stray");
        fs::write(d.0.join(TMP), b"keep").unwrap();
        fs::write(d.0.join(name), []).unwrap();
        refused(&d, p, UnknownEntry(name.into()));
    }
}
#[test]
fn open_unknown_entry_refused_impostors() {
    let outside = dir("backup-target");
    for name in ["backup", "evidence", TWO, TMP] {
        let (d, p) = recorded("impostor");
        let path = d.0.join(name);
        if name == "backup" || name == "evidence" {
            std::os::unix::fs::symlink(&outside.0, path).unwrap();
        } else {
            fs::create_dir(path).unwrap();
        }
        refused(&d, p, UnknownEntry(name.into()));
    }
}
#[test]
fn application_evidence_directory_does_not_change_journal_replay() {
    let (d, p) = recorded("evidence");
    fs::create_dir(d.0.join("evidence")).unwrap();
    fs::write(
        d.0.join("evidence/public.bin"),
        b"application-owned evidence",
    )
    .unwrap();
    let (writer, report) = reopen(&d, p).unwrap();
    assert!(report.placement_hold.is_none());
    drop(writer);
    assert_eq!(
        fs::read(d.0.join("evidence/public.bin")).unwrap(),
        b"application-owned evidence"
    );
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

#[test]
fn known_on_disk_refuses_crc_and_missing_segment() {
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
        assert_eq!(report.cut.as_ref().unwrap().kind, CutKind::Torn);
        assert_eq!(report.placement_hold, query_placement_hold(&d.0).unwrap());
        assert_eq!(report.last_seq, Some(2));
        assert_eq!(w.synced_point(), Ok(point));
        assert!(!d.0.join(TMP).exists());
        assert_eq!(fs::read(path).unwrap(), kept);
        assert_eq!(
            fs::read(report.cut.unwrap().backup).unwrap(),
            [kept.as_slice(), partial].concat()
        );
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
    region_before_valid("disk-short-valid", &short);
}

#[test]
fn zero_then_valid_refuses() {
    region_before_valid("disk-zero-valid", &[0; 64]);
}

fn region_before_valid(tag: &str, region: &[u8]) {
    let (d, w) = fresh(tag);
    drop(w);
    tail(&d, region);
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
    assert!(!d.0.join("backup").exists());
    assert_eq!(query_placement_hold(&d.0).unwrap(), None);
}

fn check_auto(d: &Dir, at: u64, seq: u64, kind: CutKind) -> PlacementHold {
    let path = d.0.join(SEG);
    let before = fs::read(&path).unwrap();
    let len = u64::try_from(before.len())
        .unwrap()
        .checked_sub(at)
        .unwrap();
    let (_, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(report.dropped_torn, Some(DroppedTorn { at, len }));
    assert_eq!(report.last_seq, Some(seq));
    let hold = report.placement_hold.unwrap();
    assert_eq!(hold.last_seq, seq);
    assert_eq!((hold.cut.kind, hold.cut.at, hold.cut.len), (kind, at, len));
    assert_eq!(report.cut.as_ref(), Some(&hold.cut));
    assert_eq!(fs::read(&hold.cut.backup).unwrap(), before);
    assert_eq!(
        fs::read(path).unwrap(),
        before.get(..usize::try_from(at).unwrap()).unwrap()
    );
    assert_eq!(query_placement_hold(&d.0).unwrap().as_ref(), Some(&hold));
    hold
}

#[test]
fn zero_tail_at_eof_recovers() {
    for len in [1, 3, 64] {
        let (d, _) = recorded("disk-zero-eof");
        let at = d.0.join(SEG).metadata().unwrap().len();
        tail(&d, &vec![0; len]);
        check_auto(&d, at, 1, CutKind::Zero);
    }
}

#[test]
fn c07_synced_length_flip() {
    let (d, mut w) = fresh("disk-length-flip");
    w.append(6, 0, 0, &[7; 20]).unwrap();
    assert_eq!(commit(&mut w), (2, 2));
    let path = d.0.join(SEG);
    let at = path.metadata().unwrap().len();
    w.append(6, 0, 0, &[8; 20]).unwrap();
    assert_eq!(commit(&mut w), (3, 3));
    drop(w);
    let mut bytes = fs::read(&path).unwrap();
    let length = bytes
        .get_mut(usize::try_from(at.checked_add(4).unwrap()).unwrap())
        .unwrap();
    assert_eq!(*length, 20);
    *length = 64;
    fs::write(path, bytes).unwrap();
    check_auto(&d, at, 2, CutKind::Torn);
}

fn disk_refusal(tag: &str, suffix: &[u8], reason: pm_codec::CorruptReason) {
    let (d, _) = recorded(tag);
    let path = d.0.join(SEG);
    let offset = path.metadata().unwrap().len();
    tail(&d, suffix);
    let before = fs::read(&path).unwrap();
    fs::write(d.0.join(TMP), b"orphan").unwrap();
    assert_eq!(
        Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).err(),
        Some(Refused {
            segment: 0,
            offset,
            reason
        })
    );
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(!d.0.join(TMP).exists());
    assert!(!d.0.join("backup").exists());
    assert_eq!(query_placement_hold(&d.0).unwrap(), None);
}

#[test]
fn disk_suffix_pins() {
    use pm_codec::CorruptReason::*;
    for suffix in [
        b"b".as_slice(),
        b"\0",
        b"P",
        &[0xff],
        b"bad",
        &[0xff; 43],
        &[0xff; 44],
        b"P\0",
        b"\0x",
        b"\0\0\0\0x",
    ] {
        if suffix == b"P" || suffix == b"\0" {
            let (d, _) = recorded("disk-single-drop");
            let at = d.0.join(SEG).metadata().unwrap().len();
            tail(&d, suffix);
            check_auto(
                &d,
                at,
                1,
                if suffix == b"P" {
                    CutKind::Torn
                } else {
                    CutKind::Zero
                },
            );
        } else {
            disk_refusal("disk-pin-refusal", suffix, DurableDamage);
        }
    }
    for len in [MAX_PAYLOAD + 1, u32::MAX] {
        let mut header = frame(2, 6, 1, 0, 7);
        *header
            .get_mut(4..8)
            .unwrap()
            .first_chunk_mut::<4>()
            .unwrap() = len.to_le_bytes();
        disk_refusal("disk-length-limit", &header, DurableDamage);
    }
    disk_refusal("disk-large-zero", &vec![0; 5 << 20], TailTooLong);
    disk_refusal("disk-seq-gap", &frame(3, 6, 1, 0, 7), SeqGap);
}

#[test]
fn zero_in_middle_refuses() {
    let mut bytes = frame(2, 6, 1, 0, 7);
    bytes.get_mut(HEADER_LEN..HEADER_LEN + 8).unwrap().fill(0);
    assert_eq!(
        decode_at(&bytes, 0).unwrap_err(),
        pm_codec::DecodeError::BadCrc
    );
    disk_refusal(
        "disk-zero-payload",
        &bytes,
        pm_codec::CorruptReason::DurableDamage,
    );
}

#[test]
fn placement_hold_survives_until_release() {
    let (d, _) = recorded("disk-hold-release");
    let at = d.0.join(SEG).metadata().unwrap().len();
    // Repeat at the same offset with identical bytes after releasing the first cut.
    for _ in 0..2 {
        tail(&d, b"P");
        let hold = check_auto(&d, at, 1, CutKind::Torn);
        let (_, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
        assert_eq!(report.cut.as_ref(), Some(&hold.cut));
        assert_eq!(report.placement_hold.as_ref(), Some(&hold));
        release_placement_hold(&d.0, &hold, OperatorAck::new("venue reconciled").unwrap()).unwrap();
        assert_eq!(query_placement_hold(&d.0).unwrap(), None);
        assert_eq!(
            Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk)
                .unwrap()
                .1
                .placement_hold,
            None
        );
    }
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "Page stride is a nonzero constant"
)]
fn c11_page_boundary_tears() {
    let (source, mut writer) = fresh("disk-c11-source");
    writer.append(6, 0, 0, b"kept").unwrap();
    let (_, ack) = commit(&mut writer);
    let path = source.0.join(SEG);
    let at = path.metadata().unwrap().len();
    writer.append(6, 0, 0, &vec![7; 200 << 10]).unwrap();
    commit(&mut writer);
    drop(writer);
    let end = path.metadata().unwrap().len();
    for length in (at.next_multiple_of(4096)..end).step_by(4096).chain([
        at + 1,
        at + 43,
        at + 44,
        at + 45,
        end - 1,
    ]) {
        let d = dir("disk-c11-copy");
        let copy = d.0.join(SEG);
        fs::copy(&path, &copy).unwrap();
        fs::File::options()
            .write(true)
            .open(&copy)
            .unwrap()
            .set_len(length)
            .unwrap();
        check_auto(&d, at, ack, CutKind::Torn);
        let kept = fs::read(copy).unwrap();
        let mut offset = 0;
        for seq in 1..=ack {
            let frame = decode_at(&kept, offset).unwrap();
            assert_eq!(frame.header.seq, seq);
            offset += frame.total_len();
        }
        assert_eq!(offset, kept.len());
    }
}

#[path = "journal/typed_append.rs"]
mod typed_append;

fn release(d: &Dir, hold: &PlacementHold) -> Result<(), OpenError> {
    release_placement_hold(&d.0, hold, OperatorAck::new("reviewed").unwrap())
}

#[test]
fn second_tear_groups_immutable_evidence() {
    let (d, point) = recorded("hold-followup-retear");
    let path = d.0.join(SEG);
    let prefix = fs::read(&path).unwrap();
    tail(&d, b"P");
    let original = check_auto(&d, u64::try_from(prefix.len()).unwrap(), 1, CutKind::Torn);
    let first = fs::read(&original.cut.backup).unwrap();
    let count = || fs::read_dir(d.0.join("backup")).unwrap().count();
    let initial = count();
    tail(&d, b"P");
    assert_eq!(
        check_auto(&d, u64::try_from(prefix.len()).unwrap(), 1, CutKind::Torn),
        original
    );
    assert_eq!(count(), initial);
    tail(&d, b"PM");
    let second = fs::read(&path).unwrap();
    let (_, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    let backup = report.cut.unwrap().backup;
    assert_ne!(backup, original.cut.backup);
    assert_eq!(fs::read(&backup).unwrap(), second);
    assert_eq!(fs::read(&original.cut.backup).unwrap(), first);
    assert_eq!(fs::read(path).unwrap(), prefix);
    assert_eq!(report.placement_hold.as_ref(), Some(&original));
    let second_count = count();
    tail(&d, b"PM");
    assert_eq!(
        Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk)
            .unwrap()
            .1
            .cut
            .unwrap()
            .backup,
        backup
    );
    assert_eq!(count(), second_count);
    assert_eq!(
        reopen(&d, point).unwrap().1.placement_hold.as_ref(),
        Some(&original)
    );
    let (w, report) =
        Writer::open_acknowledged(&d.0, 7, OperatorAck::new("checked").unwrap()).unwrap();
    assert_eq!(report.placement_hold.as_ref(), Some(&original));
    assert_eq!(report.cut.as_ref(), Some(&original.cut));
    assert_eq!(release(&d, &original), Err(Locked));
    drop(w);
    release(&d, &original).unwrap();
    assert_eq!(query_placement_hold(&d.0).unwrap(), None);
}

#[test]
fn largest_hold_releases_first_and_checks_release_hash() {
    let (d, _) = recorded("hold-followup-max");
    let path = d.0.join(SEG);
    let at = path.metadata().unwrap().len();
    tail(&d, b"P");
    let small = check_auto(&d, at, 1, CutKind::Torn);
    let (mut w, _) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    w.append(6, 0, 0, b"advance").unwrap();
    w.commit().unwrap();
    drop(w);
    let at = path.metadata().unwrap().len();
    tail(&d, b"P");
    let large = check_auto(&d, at, 2, CutKind::Torn);
    assert_eq!(
        release(&d, &small),
        Err(Io(std::io::ErrorKind::InvalidInput))
    );
    release(&d, &large).unwrap();
    assert_eq!(query_placement_hold(&d.0).unwrap(), Some(small));
    fs::write(
        large.cut.backup.with_added_extension("release"),
        format!("backup_sha256={}\tnote=reviewed\n", "00".repeat(32)),
    )
    .unwrap();
    assert_eq!(
        query_placement_hold(&d.0),
        Err(Io(std::io::ErrorKind::InvalidData))
    );
    assert_eq!(
        Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).err(),
        Some(Io(std::io::ErrorKind::InvalidData))
    );
}

#[test]
fn disk_exact_zero_limit() {
    let (d, _) = recorded("hold-followup-zero-limit");
    let at = d.0.join(SEG).metadata().unwrap().len();
    tail(&d, &vec![0; usize::try_from(MAX_ROUND_BYTES).unwrap()]);
    check_auto(&d, at, 1, CutKind::Zero);
    disk_refusal(
        "hold-followup-zero-over",
        &vec![0; usize::try_from(MAX_ROUND_BYTES + 1).unwrap()],
        pm_codec::CorruptReason::TailTooLong,
    );
}

#[test]
fn held_prepared_requires_reconciliation() {
    use std::cell::Cell;
    struct Venue(ReconcileAnswer, Cell<u32>, Cell<bool>, Cell<u32>);
    impl VenueReconcile for Venue {
        fn get(&self, hash: &[u8; 32]) -> ReconcileAnswer {
            self.3.set(self.3.get() + 1);
            assert_eq!(hash, typed_append::held_fixture(2).0.order_hash());
            self.0
        }
        fn adopt(&self, p: &Prepared, answer: ReconcileAnswer) -> Result<(), OpenError> {
            if answer != self.0 || p != &typed_append::held_fixture(2).0 {
                return Err(Io(std::io::ErrorKind::InvalidData));
            }
            if self.2.replace(false) {
                return Err(Io(std::io::ErrorKind::Interrupted));
            }
            self.1.set(self.1.get() + 1);
            Ok(())
        }
    }
    for answer in [
        ReconcileAnswer::Adopted,
        ReconcileAnswer::Terminal,
        ReconcileAnswer::Inconclusive,
    ] {
        let (d, mut w) = fresh(&format!("hold-followup-prepared-{answer:?}"));
        w.append_prepared(
            0,
            0,
            typed_append::held_fixture(1).0,
            &typed_append::held_fixture(1).1,
        )
        .map(|p| p.seq())
        .unwrap();
        w.commit().unwrap();
        let point = w.synced_point().unwrap();
        let path = d.0.join(SEG);
        let at = usize::try_from(path.metadata().unwrap().len()).unwrap();
        w.append_prepared(
            0,
            0,
            typed_append::held_fixture(2).0,
            &typed_append::held_fixture(2).1,
        )
        .map(|p| p.seq())
        .unwrap();
        w.commit().unwrap();
        drop(w);
        let mut bytes = fs::read(&path).unwrap();
        let len = bytes.len() - at - HEADER_LEN;
        *bytes
            .get_mut(at + 4..)
            .unwrap()
            .first_chunk_mut::<4>()
            .unwrap() = u32::try_from(len + 50).unwrap().to_le_bytes();
        // Exercise an inventoried second tear under an initially empty hold.
        if answer == ReconcileAnswer::Terminal {
            fs::write(&path, bytes.get(..at).unwrap()).unwrap();
            tail(&d, b"P");
            check_auto(&d, u64::try_from(at).unwrap(), 2, CutKind::Torn);
        }
        fs::write(&path, bytes).unwrap();
        let (mut w, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
        let hold = report.placement_hold.unwrap();
        assert_eq!(
            w.append_prepared(
                0,
                0,
                typed_append::held_fixture(1).0,
                &typed_append::held_fixture(1).1
            )
            .map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
        assert_eq!(
            w.append_prepared(
                0,
                0,
                typed_append::held_fixture(2).0,
                &typed_append::held_fixture(2).1
            )
            .map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
        drop(w);
        // Rebuild an old-format, nonempty inventory from only the damaged tail.
        let legacy_inventory = (answer == ReconcileAnswer::Adopted).then(|| {
            let path = hold.cut.backup.with_added_extension("inventory");
            let bytes = fs::read(&path).unwrap();
            assert!(!bytes.is_empty());
            fs::remove_file(&path).unwrap();
            (path, bytes)
        });
        assert_eq!(
            reopen(&d, point)
                .unwrap()
                .0
                .append_prepared(
                    0,
                    0,
                    typed_append::held_fixture(2).0,
                    &typed_append::held_fixture(2).1
                )
                .map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
        if let Some((path, bytes)) = legacy_inventory {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        assert_eq!(
            Writer::open_acknowledged(&d.0, 7, OperatorAck::new("checked").unwrap())
                .unwrap()
                .0
                .append_prepared(
                    0,
                    0,
                    typed_append::held_fixture(2).0,
                    &typed_append::held_fixture(2).1
                )
                .map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
        assert_eq!(release(&d, &hold), Err(UnknownHeld));
        let venue = Venue(
            answer,
            Cell::new(0),
            Cell::new(answer == ReconcileAnswer::Terminal),
            Cell::new(0),
        );
        if answer == ReconcileAnswer::Terminal {
            assert_eq!(
                reconcile_held_orders(&d.0, &venue),
                Err(Io(std::io::ErrorKind::Interrupted))
            );
            assert_eq!(release(&d, &hold), Err(UnknownHeld));
        }
        let result = reconcile_held_orders(&d.0, &venue);
        assert_eq!(venue.3.get(), 1);
        if answer == ReconcileAnswer::Inconclusive {
            assert_eq!(result, Err(UnknownHeld));
            assert_eq!(venue.1.get(), 0);
            assert_eq!(release(&d, &hold), Err(UnknownHeld));
            assert_eq!(query_placement_hold(&d.0).unwrap(), Some(hold));
        } else {
            result.unwrap();
            assert_eq!(venue.1.get(), 1);
            release(&d, &hold).unwrap();
            assert_eq!(query_placement_hold(&d.0).unwrap(), None);
        }
        assert_eq!(
            Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk)
                .unwrap()
                .0
                .append_prepared(
                    0,
                    0,
                    typed_append::held_fixture(2).0,
                    &typed_append::held_fixture(2).1
                )
                .map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
    }
}

#[test]
fn partial_prepared_is_not_inventoried() {
    let (d, mut w) = fresh("hold-followup-partial-prepared");
    w.append_prepared(
        0,
        0,
        typed_append::held_fixture(1).0,
        &typed_append::held_fixture(1).1,
    )
    .map(|p| p.seq())
    .unwrap();
    w.commit().unwrap();
    let path = d.0.join(SEG);
    let at = path.metadata().unwrap().len();
    w.append_prepared(
        0,
        0,
        typed_append::held_fixture(2).0,
        &typed_append::held_fixture(2).1,
    )
    .map(|p| p.seq())
    .unwrap();
    w.commit().unwrap();
    drop(w);
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(at + 100)
        .unwrap();
    let (mut w, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(
        w.append_prepared(
            0,
            0,
            typed_append::held_fixture(1).0,
            &typed_append::held_fixture(1).1
        )
        .map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    assert_eq!(
        w.append_prepared(
            0,
            0,
            typed_append::held_fixture(2).0,
            &typed_append::held_fixture(2).1
        )
        .map(|p| p.seq()),
        Ok(3)
    );
    drop(w);
    release(&d, &report.placement_hold.unwrap()).unwrap();
}
