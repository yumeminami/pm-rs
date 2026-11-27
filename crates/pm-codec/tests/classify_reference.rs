//! Exercise PMJ1 recovery on reproducible damage. A surviving later record
//! must prevent a cut. Compare complete verdicts with an independent parser
//! across generated cases, including the reason for each refusal.
//! The reference and `classify` share an author and structure, so both could
//! misread the spec the same way. Dali's separately written Python model
//! provides an independent check: 90,000 cases with zero mismatches.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::disallowed_macros,
    clippy::as_conversions,
    clippy::arithmetic_side_effects
)]

use pm_codec::CorruptReason::{self, *};
use pm_codec::DurableBound::{Fresh, Known, UnknownOperatorAcked};
use pm_codec::Verdict::{self, *};
use pm_codec::{classify, encode_record, HeaderFields, SyncPoint};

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

fn length(bytes: &[u8]) -> Option<usize> {
    let header = bytes.get(..44)?;
    let len = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
    (len <= 1 << 20).then_some(len)
}

fn frame(bytes: &[u8]) -> Option<(u64, usize)> {
    if !bytes.starts_with(b"PMJ1") {
        return None;
    }
    let total = 44 + length(bytes)?;
    let body = bytes.get(12..total)?;
    let mut crc = u32::MAX;
    for byte in bytes[4..8].iter().chain(&[0; 4]).chain(body) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0x82f6_3b78
            };
        }
    }
    (!crc == u32::from_le_bytes(bytes[8..12].try_into().ok()?))
        .then(|| (u64::from_le_bytes(body[..8].try_into().unwrap()), total))
}

type Bound = Option<(usize, usize)>;

fn reference(segments: &[&[u8]], first: u64, bound: Bound) -> Verdict {
    let mut expected = Some(first);
    let mut last_seq = None;
    let mut end = (0, 0);
    for (segment, bytes) in segments.iter().enumerate() {
        let mut offset = 0;
        while offset < bytes.len() {
            let tail = &bytes[offset..];
            if let Some((seq, size)) = frame(tail) {
                if Some(seq) != expected {
                    return mid(segment, offset, SeqGap);
                }
                expected = seq.checked_add(1);
                last_seq = Some(seq);
                offset += size;
                continue;
            }
            let refuse = |reason| mid(segment, offset, reason);
            if bound.is_some_and(|l| (segment, offset) < l) {
                return refuse(DurableDamage);
            }
            let later = std::iter::once(&tail[1..]).chain(segments[segment + 1..].iter().copied());
            for rest in later {
                if (0..rest.len()).any(|i| {
                    frame(&rest[i..]).is_some_and(|(seq, _)| expected.is_some_and(|min| seq >= min))
                }) {
                    return refuse(LaterValidRecord);
                }
            }
            if segment + 1 < segments.len() {
                return refuse(NotLastSegment);
            }
            let truncate_at = offset as u64;
            let tail_len = tail.len() as u64;
            if tail.iter().all(|&b| b == 0) {
                if bound.is_none() {
                    return refuse(ZeroTailUnproven);
                }
                if tail_len <= 4 << 20 {
                    return ZeroTail {
                        segment,
                        truncate_at,
                        tail_len,
                    };
                }
            } else if tail.len() <= 44 + length(tail).unwrap_or(0) {
                return TornTail {
                    segment,
                    truncate_at,
                    tail_len,
                };
            }
            return refuse(TailTooLong);
        }
        end = (segment, offset);
        if bound.is_some_and(|(s, o)| segment == s && offset < o) {
            return mid(segment, offset, DurableDamage);
        }
    }
    if bound.is_some_and(|l| end < l) {
        return mid(end.0, end.1, DurableDamage);
    }
    Clean {
        last_seq,
        end: end.1 as u64,
    }
}

#[derive(Debug, Default)]
struct Stats {
    cases: usize,
    reason_only: usize,
    cut_mismatch: usize,
    unsafe_cut: usize,
}

impl Stats {
    fn compare(&mut self, segments: &[&[u8]], first: u64, l: Bound, intact_last: bool) {
        let bound = l.map_or(UnknownOperatorAcked, |(segment, off)| {
            Known(SyncPoint {
                segment,
                offset: off as u64,
            })
        });
        let fresh = segments.iter().position(|s| !s.is_empty()).map_or(
            Clean {
                last_seq: None,
                end: 0,
            },
            |s| mid(s, 0, FreshNotEmpty),
        );
        for (mode, want) in [(bound, reference(segments, first, l)), (Fresh, fresh)] {
            let got = classify(segments, first, mode);
            self.cases += 1;
            if intact_last && matches!(got, TornTail { .. } | ZeroTail { .. }) {
                self.unsafe_cut += 1;
            }
            if got != want {
                if self.reason_only + self.cut_mismatch == 0 {
                    eprintln!("case {} {mode:?}: {got:?} expected {want:?}", self.cases);
                }
                match (got, want) {
                    (
                        MidCorruption {
                            segment: a,
                            offset: b,
                            ..
                        },
                        MidCorruption {
                            segment: c,
                            offset: d,
                            ..
                        },
                    ) if (a, b) == (c, d) => self.reason_only += 1,
                    _ => self.cut_mismatch += 1,
                }
            }
        }
    }
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }
}

fn build(rng: &mut Rng, n: usize, first: u64) -> (Vec<u8>, Vec<usize>) {
    let mut bytes = Vec::new();
    let mut starts = vec![0];
    for i in 0..n {
        let len = [0, 1, 3, 7, 40, 45, 90][rng.below(7)];
        let mut payload: Vec<_> = (0..len).map(|_| b"ab=1\t"[rng.below(5)]).collect();
        if len >= 8 && rng.below(4) == 0 {
            for (byte, magic) in payload.iter_mut().zip(*b"PMJ1") {
                *byte = magic;
            }
        }
        append(&mut bytes, first + i as u64, &payload);
        starts.push(bytes.len());
    }
    (bytes, starts)
}

fn exhaustive(stats: &mut Stats, bytes: &[u8], starts: &[usize], first: u64) {
    let last = starts[starts.len() - 2];
    let bounds = starts
        .iter()
        .copied()
        .chain([bytes.len() + 1])
        .map(|x| Some((0, x)))
        .chain([Some((1, 0)), Some((2, 0))]);
    for bound in std::iter::once(None).chain(bounds) {
        let mut check = |b: &[u8], intact| stats.compare(&[b], first, bound, intact);
        check(bytes, false);
        for i in 0..bytes.len() {
            check(&bytes[..i], false);
            let mut damaged = bytes.to_vec();
            for bit in 0..8 {
                damaged[i] ^= 1 << bit;
                check(&damaged, i < last);
                damaged[i] ^= 1 << bit;
            }
            damaged[i] = 0;
            check(&damaged, i < last && bytes[i] != 0);
            damaged[i..].fill(0);
            check(&damaged, false);
            let mut padded = bytes.to_vec();
            padded.resize(bytes.len() + i, 0);
            check(&padded, false);
        }
    }
    for &split in &starts[1..starts.len() - 1] {
        let (a, b) = bytes.split_at_checked(split).unwrap();
        for bound in [
            None,
            Some((0, split)),
            Some((1, 0)),
            Some((1, b.len())),
            Some((2, 0)),
            Some((3, 0)),
        ] {
            for i in 0..bytes.len() {
                let mut damaged = bytes.to_vec();
                damaged[i] ^= 0x40;
                let (x, y) = damaged.split_at_checked(split).unwrap();
                stats.compare(&[x, y], first, bound, i < last);
            }
            for i in 0..=a.len() {
                stats.compare(&[&a[..i], b], first, bound, false);
                stats.compare(&[&a[..i], &[], b], first, bound, false);
            }
            for i in 0..=b.len() {
                stats.compare(&[a, &b[..i]], first, bound, false);
                stats.compare(&[a, &[], &b[..i]], first, bound, false);
            }
        }
    }
}

fn random_case(rng: &mut Rng, stats: &mut Stats) {
    let n = 1 + rng.below(12);
    let first = if rng.below(8) == 0 {
        u64::MAX - (n - 1) as u64
    } else {
        1 + rng.below(3) as u64
    };
    let (original, starts) = build(rng, n, first);
    let mut bytes = original.clone();
    for _ in 0..1 + rng.below(3) {
        let i = rng.below(bytes.len() + 1);
        match rng.below(5) {
            0 => bytes.truncate(i),
            1 => bytes.extend((0..rng.below(120)).map(|_| rng.below(256).to_le_bytes()[0])),
            2 if i < bytes.len() => bytes[i] ^= 1 << rng.below(8),
            3 => {
                let end = (i + 1 + rng.below(60)).min(bytes.len());
                bytes[i..end].fill(0);
            }
            _ => {
                let end = (i + 1 + rng.below(8)).min(bytes.len());
                for byte in &mut bytes[i..end] {
                    *byte = rng.below(256).to_le_bytes()[0];
                }
            }
        }
    }
    let bound = match rng.below(4) {
        0 => None,
        1 => Some(starts[rng.below(n + 1)]),
        2 => Some(rng.below(bytes.len() + 50)),
        _ => Some(0),
    };
    let intact = bytes.len() == original.len()
        && bytes != original
        && bytes[starts[n - 1]..] == original[starts[n - 1]..];
    if n > 1 && rng.below(3) == 0 {
        let split = starts[1 + rng.below(n - 1)].min(bytes.len());
        let (a, b) = bytes.split_at_checked(split).unwrap();
        let bound = bound.map(|o| if o < split { (0, o) } else { (1, o - split) });
        stats.compare(&[a, b], first, bound, intact);
    } else {
        stats.compare(&[&bytes], first, bound.map(|o| (0, o)), intact);
    }
}

#[test]
fn reference_differential() {
    let mut stats = Stats::default();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    stats.compare(&[], 1, None, false);
    for (n, first) in [(1, 1), (2, 5), (3, u64::MAX - 2)] {
        let (bytes, starts) = build(&mut rng, n, first);
        stats.compare(&[&[], &bytes], 0, Some((1, 1)), false);
        exhaustive(&mut stats, &bytes, &starts, first);
    }
    let zeros = vec![0; 4_194_305];
    for bound in [None, Some((0, 0))] {
        stats.compare(&[&zeros], 1, bound, false);
    }
    let mut wrapped = Vec::new();
    append(&mut wrapped, u64::MAX, &[]);
    append(&mut wrapped, 0, &[]);
    stats.compare(&[&wrapped], u64::MAX, None, true);
    let exhaustive = stats.cases;
    for _ in 0..4000 {
        random_case(&mut rng, &mut stats);
    }
    eprintln!(
        "exhaustive={exhaustive} random={} {stats:?}",
        stats.cases - exhaustive
    );
    assert_eq!(
        (stats.reason_only, stats.cut_mismatch, stats.unsafe_cut),
        (0, 0, 0)
    );
}
