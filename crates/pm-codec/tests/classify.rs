//! Exercise recovery decisions on damaged PMJ1 bytes. Every reported offset
//! must identify the first bad record. Exact verdicts
//! detect drift; a few sampled cuts could miss boundary errors.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::disallowed_macros,
    clippy::as_conversions,
    clippy::arithmetic_side_effects
)]

use pm_codec::DurableBound::{self, Fresh, Known, UnknownOperatorAcked as Unknown};
use pm_codec::{
    classify, decode_at, encode_record, CorruptReason::*, DecodeError, HeaderFields, SyncPoint,
    Verdict, HEADER_LEN, MAX_ROUND_BYTES,
};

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

fn run(segments: &[&[u8]], bound: DurableBound) -> Verdict {
    classify(segments, 1, bound)
}
fn inspect(bytes: &[u8]) -> Verdict {
    run(&[bytes], Unknown)
}
macro_rules! tail {
    ($kind:ident, $segment:expr, $start:expr, $len:expr) => {
        Verdict::$kind {
            segment: $segment,
            truncate_at: $start as u64,
            tail_len: $len as u64,
        }
    };
}
fn mid(segment: usize, start: usize, reason: pm_codec::CorruptReason) -> Verdict {
    Verdict::MidCorruption {
        segment,
        offset: start as u64,
        reason,
    }
}
fn sync(segment: usize, end: usize) -> DurableBound {
    let offset = end as u64;
    Known(SyncPoint { segment, offset })
}
fn clean(last_seq: Option<u64>, end: u64) -> Verdict {
    Verdict::Clean { last_seq, end }
}
#[test]
fn decode_at_buffer_end_is_clean() {
    let (bytes, _) = records(1);
    assert_eq!(decode_at(&bytes, bytes.len()), Err(DecodeError::Short));
    assert_eq!(inspect(&bytes), clean(Some(1), bytes.len() as u64));
}
#[test]
fn truncate_last_record_every_offset() {
    let (bytes, s) = records(5);
    let start = s[4];
    for cut in start + 1..s[5] {
        let verdict = run(&[&bytes[..cut]], sync(0, start));
        assert_eq!(verdict, tail!(TornTail, 0, start, cut - start));
    }
    for (n, &end) in s.iter().enumerate() {
        let last_seq = (n > 0).then_some(n as u64);
        assert_eq!(inspect(&bytes[..end]), clean(last_seq, end as u64));
    }
}
#[test]
fn truncate_earlier_record_every_offset() {
    let (bytes, s) = records(5);
    // Cutting an earlier record leaves a valid record after the damage.
    for k in 0..4 {
        for cut in s[k] + 1..s[k + 1] {
            let damaged = [&bytes[..cut], &bytes[s[k + 1]..]].concat();
            assert_eq!(inspect(&damaged), mid(0, s[k], LaterValidRecord));
        }
    }
}
#[test]
fn group_commit_half_written() {
    let (mut bytes, s) = records(5);
    let half = (s[5] - s[4]) / 2;
    bytes.truncate(s[4] + half);
    assert_eq!(inspect(&bytes), tail!(TornTail, 0, s[4], half));
    append(&mut bytes, 6, b"x=6");
    assert_eq!(inspect(&bytes), mid(0, s[4], LaterValidRecord));
}
#[test]
fn magic_inside_payload() {
    let (mut bytes, s) = records(1);
    let mut payload = Vec::new();
    append(&mut payload, 9, b"x=9");
    payload[8] ^= 1;
    append(&mut payload, 1, b"x=1");
    payload.push(0);
    append(&mut bytes, 2, &payload);
    bytes.pop();
    let len = bytes.len() - s[1];
    assert_eq!(inspect(&bytes), tail!(TornTail, 0, s[1], len));
}
#[test]
fn zero_tail_after_last_fsynced() {
    let (mut bytes, s) = records(3);
    assert_eq!(MAX_ROUND_BYTES, 4_194_304);
    bytes.resize(s[3] + 4_194_304, 0);
    let verdict = run(&[&bytes], sync(0, s[3]));
    assert_eq!(verdict, tail!(ZeroTail, 0, s[3], MAX_ROUND_BYTES));
    for tail in [&bytes[..], &bytes[..s[3] + 100]] {
        assert_eq!(inspect(tail), mid(0, s[3], ZeroTailUnproven));
    }
}
#[test]
fn two_fsynced_records_zeroed() {
    let (mut bytes, s) = records(5);
    bytes[s[3]..].fill(0);
    let before = bytes.clone();
    assert_eq!(run(&[&bytes], sync(0, s[5])), mid(0, s[3], DurableDamage));
    assert_eq!(bytes, before);
}
#[test]
fn damage_before_final_segment() {
    let (bytes, s) = records(3);
    let split = s[1] + 1;
    for (next, reason) in [
        (&bytes[split..s[2]], NotLastSegment),
        (&bytes[s[2]..], LaterValidRecord),
    ] {
        assert_eq!(run(&[&bytes[..split], next], Unknown), mid(0, s[1], reason));
    }
    let (first, last) = bytes.split_at_checked(s[2]).unwrap();
    let verdict = run(&[first, last], sync(0, s[2]));
    assert_eq!(verdict, clean(Some(3), last.len() as u64));
}
#[test]
fn sequence_bounds() {
    let mut bytes = vec![0xff; HEADER_LEN];
    append(&mut bytes, 7, b"x=7");
    for (seq, reason) in [(7, LaterValidRecord), (8, TailTooLong)] {
        assert_eq!(classify(&[&bytes], seq, Unknown), mid(0, 0, reason));
    }
    bytes.clear();
    append(&mut bytes, u64::MAX, b"x=m");
    let start = bytes.len();
    append(&mut bytes, 0, b"x=0");
    let verdict = classify(&[&bytes], u64::MAX, Unknown);
    assert_eq!(verdict, mid(0, start, SeqGap));
}
#[test]
fn valid_frame_seq_gap_at_eof_refused() {
    for seq in [1, 3] {
        let (mut bytes, s) = records(1);
        append(&mut bytes, seq, b"x");
        assert_eq!(inspect(&bytes), mid(0, s[1], SeqGap));
    }
}
#[test]
fn empty_segments() {
    for segments in [&[][..], &[&[][..], &[][..]]] {
        assert_eq!(run(segments, Unknown), clean(None, 0));
    }
    assert_eq!(run(&[&[]], sync(0, 0)), clean(None, 0));
}

#[test]
fn nonzero_overlong_tail_refused() {
    let (mut bytes, s) = records(3);
    bytes.resize(s[3] + 200, 0xab);
    assert_eq!(inspect(&bytes), mid(0, s[3], TailTooLong));
}
#[test]
fn zero_tail_longer_than_round_refused() {
    assert_eq!(inspect(&vec![0; 4_194_305]), mid(0, 0, ZeroTailUnproven));
    let bytes = vec![0; 4_194_305];
    assert_eq!(run(&[&bytes], sync(0, 0)), mid(0, 0, TailTooLong));
}

#[test]
fn torn_tail_before_durable_end_refused() {
    let (bytes, s) = records(2);
    let verdict = run(&[&bytes[..s[1] + 1]], sync(0, s[2]));
    assert_eq!(verdict, mid(0, s[1], DurableDamage));
}
#[test]
fn clean_end_before_durable_end_refused() {
    let (bytes, s) = records(2);
    for bound in [sync(0, s[2]), sync(1, 0)] {
        assert_eq!(run(&[&bytes[..s[1]]], bound), mid(0, s[1], DurableDamage));
    }
}
#[test]
fn shortened_durable_segment_not_hidden_by_later_segment() {
    let (bytes, s) = records(3);
    let bound = sync(0, s[2]);
    let damage = mid(0, s[1], DurableDamage);
    for next in [&[][..], &[0][..], &[0xab][..]] {
        assert_eq!(run(&[&bytes[..s[1]], next], bound), damage);
    }
    assert_eq!(run(&[&bytes[..s[2]], &[]], bound), clean(Some(2), 0));
}

#[test]
fn fresh_bound() {
    let (bytes, _) = records(1);
    assert_eq!(run(&[&[]], Fresh), clean(None, 0));
    for first in [&bytes[..], &[0][..]] {
        assert_eq!(run(&[first], Fresh), mid(0, 0, FreshNotEmpty));
    }
    assert_eq!(run(&[&[], &bytes], Fresh), mid(1, 0, FreshNotEmpty));
}

#[test]
fn torn_limit_is_exact() {
    let (mut frame, _) = records(1);
    frame[8] ^= 1;
    let mut header = [*b"PMJ1", u32::MAX.to_le_bytes()].concat();
    header.resize(HEADER_LEN, 0);
    for (mut bytes, limit) in [(frame, 47), (header, 44)] {
        assert_eq!(inspect(&bytes), tail!(TornTail, 0, 0, limit));
        bytes.push(0xab);
        assert_eq!(inspect(&bytes), mid(0, 0, TailTooLong));
    }
}

#[test]
fn unknown_bound_zero_tail_unproven() {
    let (mut bytes, s) = records(1);
    for n in [1, 44, 100] {
        bytes.resize(s[1] + n, 0);
        assert_eq!(inspect(&bytes), mid(0, s[1], ZeroTailUnproven));
        if n <= 44 {
            assert_eq!(run(&[&bytes], sync(0, s[1])), tail!(ZeroTail, 0, s[1], n));
        }
    }
}

#[test]
fn damage_in_later_segment_reports_its_segment() {
    let (bytes, s) = records(4);
    let first = &bytes[..s[2]];
    let end = s[3] - s[2];
    let bound = sync(1, end);
    let torn_bytes = &bytes[s[2]..s[3] + 5];
    assert_eq!(run(&[first, torn_bytes], bound), tail!(TornTail, 1, end, 5));
    let zero_bytes = [&bytes[s[2]..s[3]], &[0; 10]].concat();
    let verdict = run(&[first, &zero_bytes], bound);
    assert_eq!(verdict, tail!(ZeroTail, 1, end, 10));
}

#[test]
fn seq_gap_before_durable_damage() {
    let (mut bytes, s) = records(2);
    append(&mut bytes, 5, b"x=5");
    let verdict = run(&[&bytes], sync(0, s[2] + 1));
    assert_eq!(verdict, mid(0, s[2], SeqGap));
}

#[test]
fn durable_damage_before_later_valid_record() {
    let (mut bytes, s) = records(3);
    bytes[s[1] + HEADER_LEN] ^= 1;
    assert_eq!(run(&[&bytes], sync(0, s[3])), mid(0, s[1], DurableDamage));
    assert_eq!(inspect(&bytes), mid(0, s[1], LaterValidRecord));
}

#[test]
fn later_valid_record_in_non_adjacent_segment() {
    let (bytes, s) = records(3);
    let segments = [&bytes[..s[1] + 1], &[], &bytes[s[2]..]];
    assert_eq!(run(&segments, Unknown), mid(0, s[1], LaterValidRecord));
}
