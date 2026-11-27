//! Classify PMJ1 damage so recovery can decide whether to truncate.
//! Records stay within segments and sequence numbers continue across them.
//! Fresh journals must be empty. A known durable bound may be stale.
//! An acknowledged unknown bound permits only nonzero tail cuts. The writer backs up cut bytes
//! and raises an alarm because damage after the bound can resemble a torn write.
//! Report the first damaged start without changing bytes. Skipping by a
//! damaged length could miss a later valid frame, so scan every byte.

use crate::{decode_at, header_len_at, HEADER_LEN};

/// Lower bound on the exclusive durable end, ordered by segment and then local offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SyncPoint {
    /// Zero-based segment number.
    pub segment: usize,
    /// Exclusive durable end in that segment.
    pub offset: u64,
}

/// Caller's knowledge of the durable end of the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurableBound {
    /// The journal has never been written.
    Fresh,
    /// A synced prefix ends at this position.
    Known(SyncPoint),
    /// The operator acknowledged that the durable end is unknown.
    UnknownOperatorAcked,
}

/// Evidence that prevents automatic truncation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorruptReason {
    /// A journal declared fresh contains bytes.
    FreshNotEmpty,
    /// A complete later frame survived the damage.
    LaterValidRecord,
    /// A checksum-valid frame breaks sequence continuity.
    SeqGap,
    /// The damaged start or observed end precedes the durable bound.
    DurableDamage,
    /// Damage starts outside the final segment.
    NotLastSegment,
    /// The suffix exceeds its applicable byte limit.
    TailTooLong,
    /// The caller supplied no durable bound for the zero suffix.
    ZeroTailUnproven,
}

/// Classification of the supplied journal prefix and suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// All supplied records passed validation.
    Clean {
        /// Sequence of the last complete record, if present.
        last_seq: Option<u64>,
        /// Exclusive end in the final segment.
        end: u64,
    },
    /// A bounded nonzero suffix follows the valid prefix.
    TornTail {
        /// Zero-based segment containing the first damaged record.
        segment: usize,
        /// Start of the removable suffix in this segment.
        truncate_at: u64,
        /// Byte count of the removable suffix.
        tail_len: u64,
    },
    /// A bounded zero suffix starts at or beyond a known durable bound.
    ZeroTail {
        /// Zero-based segment containing the first damaged record.
        segment: usize,
        /// Start of the removable suffix in this segment.
        truncate_at: u64,
        /// Byte count of the removable suffix.
        tail_len: u64,
    },
    /// Recovery must preserve the damaged segment.
    MidCorruption {
        /// Zero-based segment containing the first damaged record.
        segment: usize,
        /// Start of the first damaged record in this segment.
        offset: u64,
        /// Evidence for refusing the cut.
        reason: CorruptReason,
    },
}

/// Inspect ordered segments. The bytewise scan costs O(bytes * record size)
/// in the worst case when many candidate headers require checksum validation.
/// `classify` protects `L.segment` and later segments only. It cannot detect an earlier segment
/// shortened exactly at a record boundary because it checks only `L.segment`'s length
/// against `L.offset`. The P9 chain check covers that gap.
/// The caller verifies sealed earlier segments against the §9 chain and manifest before calling
/// `classify`, and passes the real, un-compacted segment list.
pub fn classify(segments: &[&[u8]], expected_first_seq: u64, bound: DurableBound) -> Verdict {
    let mut expected = Some(expected_first_seq);
    let mut last_seq = None;
    let mut remaining = segments.iter().copied().enumerate();
    let mut end = SyncPoint {
        segment: 0,
        offset: 0,
    };
    while let Some((segment, bytes)) = remaining.next() {
        if bound == DurableBound::Fresh && !bytes.is_empty() {
            return SyncPoint { segment, offset: 0 }.damage(CorruptReason::FreshNotEmpty);
        }
        let mut tail = bytes;
        while !tail.is_empty() {
            let offset = byte_count(bytes.len().saturating_sub(tail.len()));
            let point = SyncPoint { segment, offset };
            if let Ok(record) = decode_at(tail, 0) {
                if Some(record.header.seq) != expected {
                    return point.damage(CorruptReason::SeqGap);
                }
                if let Some(rest) = tail.get(record.total_len()..) {
                    last_seq = Some(record.header.seq);
                    expected = record.header.seq.checked_add(1);
                    tail = rest;
                    continue;
                }
            }
            if matches!(bound, DurableBound::Known(l) if point < l) {
                return point.damage(CorruptReason::DurableDamage);
            }
            let tail_len = byte_count(tail.len());
            let has_candidate = |buf: &[u8], start| {
                (start..buf.len()).any(|i| {
                    decode_at(buf, i).is_ok_and(|r| expected.is_some_and(|min| r.header.seq >= min))
                })
            };
            let is_final = remaining.len() == 0;
            let reason = if has_candidate(tail, 1) || remaining.any(|(_, b)| has_candidate(b, 0)) {
                CorruptReason::LaterValidRecord
            } else if !is_final {
                CorruptReason::NotLastSegment
            } else if tail.iter().all(|&b| b == 0) {
                if bound == DurableBound::UnknownOperatorAcked {
                    return point.damage(CorruptReason::ZeroTailUnproven);
                }
                if tail_len <= crate::MAX_ROUND_BYTES {
                    return Verdict::ZeroTail {
                        segment,
                        truncate_at: offset,
                        tail_len,
                    };
                }
                CorruptReason::TailTooLong
            } else if tail_len <= tail_limit(tail) {
                return Verdict::TornTail {
                    segment,
                    truncate_at: offset,
                    tail_len,
                };
            } else {
                CorruptReason::TailTooLong
            };
            return point.damage(reason);
        }
        end = SyncPoint {
            segment,
            offset: byte_count(bytes.len()),
        };
        if matches!(bound, DurableBound::Known(l) if segment == l.segment && end < l) {
            return end.damage(CorruptReason::DurableDamage);
        }
    }
    if matches!(bound, DurableBound::Known(l) if end < l) {
        return end.damage(CorruptReason::DurableDamage);
    }
    Verdict::Clean {
        last_seq,
        end: end.offset,
    }
}

impl SyncPoint {
    fn damage(self, reason: CorruptReason) -> Verdict {
        Verdict::MidCorruption {
            segment: self.segment,
            offset: self.offset,
            reason,
        }
    }
}

fn tail_limit(tail: &[u8]) -> u64 {
    let len = header_len_at(tail, 0).unwrap_or(0);
    byte_count(HEADER_LEN).saturating_add(u64::from(len))
}

fn byte_count(n: usize) -> u64 {
    // Every slice length fits in u64 on 64-bit and narrower targets.
    u64::try_from(n).unwrap_or(u64::MAX)
}
