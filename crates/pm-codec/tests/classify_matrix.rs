//! Flip each byte of selected PMJ1 records to check recovery boundaries.
//! A later valid record must prevent truncation. A torn final record must
//! be cut at its start. Pin each torn offset because aggregate counts
//! could hide two bytes exchanging verdicts.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::disallowed_macros,
    clippy::as_conversions,
    clippy::arithmetic_side_effects
)]

use pm_codec::CorruptReason::{self, *};
use pm_codec::DurableBound::UnknownOperatorAcked;
use pm_codec::Verdict::{self, *};
use pm_codec::{classify, encode_record, HeaderFields};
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

fn mid(segment: usize, offset: usize, reason: CorruptReason) -> Verdict {
    MidCorruption {
        segment,
        offset: offset as u64,
        reason,
    }
}

#[test]
fn byte_flip_matrix() {
    let mut bytes = Vec::new();
    for seq in 1..=50 {
        append(&mut bytes, seq, b"x=1");
    }
    let rec_len = bytes.len() / 50;
    assert_eq!(rec_len, 47);
    assert_eq!(bytes.len(), 50 * rec_len);
    assert_eq!(
        classify(&[&bytes], 1, UnknownOperatorAcked),
        Clean {
            last_seq: Some(50),
            end: 2350,
        }
    );

    let mut actual = String::new();
    for k in [1, 25, 49, 50] {
        let start = (k - 1) * rec_len;
        let reason = if k == 50 {
            TailTooLong
        } else {
            LaterValidRecord
        };
        let cut = TornTail {
            segment: 0,
            truncate_at: start as u64,
            tail_len: rec_len as u64,
        };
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
            ("payload", 44..47),
        ] {
            let mut torn = Vec::new();
            let mut middle = 0;
            for i in range {
                bytes[start + i] ^= 0xff;
                let verdict = classify(&[&bytes], 1, UnknownOperatorAcked);
                bytes[start + i] ^= 0xff;
                if k == 50 && verdict == cut {
                    torn.push(i.to_string());
                } else {
                    assert_eq!(verdict, mid(0, start, reason), "record {k} offset {i}");
                    middle += 1;
                }
            }
            let count = torn.len();
            let offsets = torn.join(",");
            writeln!(
                actual,
                "{k} {field} MidCorruption={middle} TornTail={count} torn={offsets}"
            )
            .unwrap();
        }
    }
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/pmj/byte_flip_matrix.txt",
    );
    #[expect(clippy::panic, reason = "Report the unreadable golden path.")]
    let golden =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    for (i, (got, expected)) in actual
        .split_inclusive('\n')
        .zip(golden.split_inclusive('\n'))
        .enumerate()
    {
        assert_eq!(got, expected, "golden row {}", i + 1);
    }
    assert_eq!(actual.lines().count(), golden.lines().count(), "row count");
}
