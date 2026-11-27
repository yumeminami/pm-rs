//! Exercise recovery decisions on damaged PMJ1 bytes. Every reported offset
//! must identify the first bad record. Exact verdicts and a reviewed golden
//! fail on drift; a few sampled cuts could miss boundary errors.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::disallowed_macros,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use pm_codec::{
    classify, decode_at, encode_record, CorruptReason::*, DecodeError, HeaderFields, SyncPoint,
    Verdict, HEADER_LEN,
};
use std::fmt::Write;

fn append(bytes: &mut Vec<u8>, seq: u64, payload: &[u8]) {
    let fields = HeaderFields {
        seq,
        kind: 1,
        schema_ver: 1,
        run_id: 0,
        utc_ns: 0,
        mono_ns: 0,
    };
    encode_record(&fields, payload, bytes).unwrap();
}

// Include EOF as a sentinel so each adjacent pair bounds one record.
fn records(n: u64) -> (Vec<u8>, Vec<usize>) {
    let mut bytes = Vec::new();
    let mut starts = vec![0];
    for seq in 1..=n {
        append(&mut bytes, seq, b"x=1");
        starts.push(bytes.len());
    }
    (bytes, starts)
}

#[rustfmt::skip]
fn inspect(bytes: &[u8]) -> Verdict { classify(&[bytes], 1, None) }
#[rustfmt::skip]
fn torn(start: usize, len: usize) -> Verdict {
    Verdict::TornTail { segment: 0, truncate_at: start as u64, tail_len: len as u64 }
}
#[rustfmt::skip]
fn mid(start: usize, reason: pm_codec::CorruptReason) -> Verdict {
    Verdict::MidCorruption { segment: 0, offset: start as u64, reason }
}
#[rustfmt::skip]
fn sync(segment: usize, end: usize) -> Option<SyncPoint> { Some(SyncPoint { segment, offset: end as u64 }) }
#[rustfmt::skip]
fn clean(last_seq: Option<u64>, end: usize) -> Verdict { Verdict::Clean { last_seq, end: end as u64 } }
#[test]
fn decode_at_buffer_end_is_clean() {
    let (bytes, _) = records(1);
    assert_eq!(decode_at(&bytes, bytes.len()), Err(DecodeError::Short));
    assert_eq!(inspect(&bytes), clean(Some(1), bytes.len()));
}
#[test]
fn truncate_last_record_every_offset() {
    let (bytes, s) = records(5);
    for cut in s[4] + 1..s[5] {
        assert_eq!(inspect(&bytes[..cut]), torn(s[4], cut - s[4]));
    }
    for (n, &end) in s.iter().enumerate() {
        let last_seq = (n > 0).then_some(n as u64);
        assert_eq!(inspect(&bytes[..end]), clean(last_seq, end));
    }
}
#[test]
fn truncate_earlier_record_every_offset() {
    let (bytes, s) = records(5);
    for k in 0..4 {
        for cut in s[k] + 1..s[k + 1] {
            let damaged = [&bytes[..cut], &bytes[s[k + 1]..]].concat();
            assert_eq!(inspect(&damaged), mid(s[k], LaterValidRecord));
        }
    }
}
#[test]
fn byte_flip_matrix() {
    let (mut bytes, s) = records(50);
    let mut actual = String::new();
    for k in [1, 25, 49, 50] {
        let reason = if k == 50 {
            TailTooLong
        } else {
            LaterValidRecord
        };
        let start = s[k - 1];
        for (field, range) in [
            ("magic", 0..4),
            ("len", 4..8),
            ("crc", 8..12),
            ("seq", 12..20),
            ("kind", 20..22),
            ("schema_ver", 22..24),
            ("run_id", 24..28),
            ("utc_ns", 28..36),
            ("mono_ns", 36..44),
            ("payload", HEADER_LEN..HEADER_LEN + 3),
        ] {
            let (mut middle, mut tail) = (0, 0);
            for i in range {
                bytes[start + i] ^= 0xff;
                let verdict = inspect(&bytes);
                bytes[start + i] ^= 0xff;
                if k == 50 && verdict == torn(start, s[k] - start) {
                    tail += 1;
                } else {
                    assert_eq!(verdict, mid(start, reason));
                    middle += 1;
                }
            }
            writeln!(actual, "{k} {field} MidCorruption={middle} TornTail={tail}").unwrap();
        }
    }
    let golden = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/pmj/byte_flip_matrix.txt"
    ))
    .unwrap();
    assert_eq!(actual, golden);
}
#[test]
fn group_commit_half_written() {
    let (mut bytes, s) = records(5);
    let half = (s[5] - s[4]) / 2;
    bytes.truncate(s[4] + half);
    assert_eq!(inspect(&bytes), torn(s[4], half));
    append(&mut bytes, 6, b"x=6");
    assert_eq!(inspect(&bytes), mid(s[4], LaterValidRecord));
}
#[test]
fn magic_inside_payload() {
    let (mut bytes, _) = records(1);
    let start = bytes.len();
    let mut payload = Vec::new();
    append(&mut payload, 9, b"x=9");
    payload[8] ^= 1;
    append(&mut payload, 1, b"x=1");
    payload.push(0);
    append(&mut bytes, 2, &payload);
    bytes.pop();
    assert_eq!(inspect(&bytes), torn(start, bytes.len() - start));
}
#[test]
fn zero_tail_after_last_fsynced() {
    let (mut bytes, s) = records(3);
    bytes.resize(s[3] + pm_codec::MAX_ROUND_BYTES as usize, 0);
    assert_eq!(
        classify(&[&bytes], 1, sync(0, s[3])),
        Verdict::ZeroTail {
            segment: 0,
            truncate_at: s[3] as u64,
            tail_len: pm_codec::MAX_ROUND_BYTES
        }
    );
    assert_eq!(inspect(&bytes), mid(s[3], ZeroTailUnproven));
    assert_eq!(inspect(&bytes[..s[3] + 100]), mid(s[3], ZeroTailUnproven));
}
#[test]
fn two_fsynced_records_zeroed() {
    let (mut bytes, s) = records(5);
    bytes[s[3]..].fill(0);
    let before = bytes.clone();
    let verdict = classify(&[&bytes], 1, sync(0, s[5]));
    assert_eq!(verdict, mid(s[3], DurableDamage));
    assert_eq!(bytes, before);
}
#[test]
fn nonzero_overlong_tail_refused() {
    let (mut bytes, s) = records(3);
    bytes.resize(s[3] + 200, 0xab);
    assert_eq!(inspect(&bytes), mid(s[3], TailTooLong));
    assert_eq!(bytes.len() - s[3], 200);
}
#[test]
fn damage_before_final_segment() {
    let (bytes, s) = records(3);
    let split = s[1] + 1;
    for (next, reason) in [
        (&bytes[split..s[2]], NotLastSegment),
        (&bytes[s[2]..], LaterValidRecord),
    ] {
        let verdict = classify(&[&bytes[..split], next], 1, None);
        assert_eq!(verdict, mid(s[1], reason));
    }
    let (first, last) = (&bytes[..s[2]], &bytes[s[2]..]);
    let verdict = classify(&[first, last], 1, sync(0, s[2]));
    assert_eq!(verdict, clean(Some(3), last.len()));
}
#[test]
fn sequence_bounds() {
    let mut bytes = vec![0xff; HEADER_LEN];
    append(&mut bytes, 7, b"x=7");
    assert_eq!(classify(&[&bytes], 7, None), mid(0, LaterValidRecord));
    assert_eq!(classify(&[&bytes], 8, None), mid(0, TailTooLong));
    bytes.clear();
    append(&mut bytes, u64::MAX, b"x=m");
    let start = bytes.len();
    append(&mut bytes, 0, b"x=0");
    assert_eq!(classify(&[&bytes], u64::MAX, None), mid(start, SeqGap));
}
#[test]
fn empty_segments() {
    for segments in [&[][..], &[&[][..], &[][..]]] {
        assert_eq!(classify(segments, 1, None), clean(None, 0));
    }
    assert_eq!(classify(&[&[]], 1, sync(0, 0)), clean(None, 0));
}
#[test]
fn torn_tail_before_durable_end_refused() {
    let (bytes, s) = records(2);
    let verdict = classify(&[&bytes[..s[1] + 1]], 1, sync(0, s[2]));
    assert_eq!(verdict, mid(s[1], DurableDamage));
}
#[test]
fn valid_frame_seq_gap_at_eof_refused() {
    for seq in [1, 3] {
        let (mut bytes, s) = records(1);
        append(&mut bytes, seq, b"x");
        assert_eq!(inspect(&bytes), mid(s[1], SeqGap));
    }
}
#[test]
fn clean_end_before_durable_end_refused() {
    let (bytes, s) = records(2);
    let prefix = &bytes[..s[1]];
    for bound in [sync(0, s[2]), sync(1, 0)] {
        assert_eq!(classify(&[prefix], 1, bound), mid(s[1], DurableDamage));
    }
}
#[test]
fn zero_tail_longer_than_round_refused() {
    let bytes = vec![0; pm_codec::MAX_ROUND_BYTES as usize + 1];
    assert_eq!(classify(&[&bytes], 1, sync(0, 0)), mid(0, TailTooLong));
}
