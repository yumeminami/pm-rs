//! Job: Expose the newest book or reference observation.
//! Why: The paired_book_coverage gate stalled independent consumers.
//! Guarantees: Reads never wait or mutate. Only increasing (generation, version) pairs replace the value.
//! Failure: Count fenced frames. Future timestamps, empty or malformed books and nonpositive references are Invalid.
//! Rejected: Waiting for paired updates or detecting feed gaps here. The caller samples time after reading.
//! Design: DESIGN.md section 14.2

use crate::error::{LoopError, Result};
use pm_types::{InstrumentId, Price, Qty};
/// Monotonic timestamp in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonoNs(pub u64);
/// Identity of a continuous feed session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation(pub u64);
/// Best visible prices and sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BookTop {
    /// Best buy level.
    pub bid: Option<(Price, Qty)>,
    /// Best sell level.
    pub ask: Option<(Price, Qty)>,
}
/// Top of book observed for one instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BookSnapshot {
    /// Instrument being quoted.
    pub instrument: InstrumentId,
    /// Feed session.
    pub generation: Generation,
    /// Book revision within the session.
    pub version: u64,
    /// Local receive time.
    pub received: MonoNs,
    /// Venue timestamp in milliseconds when available.
    pub venue_ms: Option<u64>,
    /// Visible touch.
    pub top: BookTop,
    /// Whether trading is permitted.
    pub tradable: bool,
}
/// Observed reference price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReferenceSnapshot {
    /// Reference feed session.
    pub generation: Generation,
    /// Observation revision.
    pub version: u64,
    /// Local receive time.
    pub received: MonoNs,
    /// Reference price in millionths.
    pub price_micros: i64,
}
/// Single overwrite slot for book and reference consumers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Latest<T> {
    value: Option<T>,
    version: u64,
    fence: Option<(Generation, u64)>,
    overwritten: u64,
    rejected_old_generation: u64,
    rejected_old_version: u64,
}
/// Cumulative slot activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatestStats {
    /// Accepted frames that replaced an existing value.
    pub overwritten: u64,
    /// Frames rejected from an older generation.
    pub rejected_old_generation: u64,
    /// Frames rejected for a non-increasing version within the current generation.
    pub rejected_old_version: u64,
}
impl<T: Clone> Latest<T> {
    /// Create an empty slot at revision zero.
    pub fn new() -> Self {
        Self {
            value: None,
            version: 0,
            fence: None,
            overwritten: 0,
            rejected_old_generation: 0,
            rejected_old_version: 0,
        }
    }
    fn store(&mut self, value: T, generation: Generation, version: u64) -> Result<u64> {
        if let Some((g, v)) = self.fence {
            let counter = if generation < g {
                Some(&mut self.rejected_old_generation)
            } else if generation == g && version <= v {
                Some(&mut self.rejected_old_version)
            } else {
                None
            };
            if let Some(count) = counter {
                *count = count.checked_add(1).ok_or(LoopError::Overflow)?;
                return Err(LoopError::Stale);
            }
        }
        let revision = self.version.checked_add(1).ok_or(LoopError::Overflow)?;
        if self.value.is_some() {
            self.overwritten = self.overwritten.checked_add(1).ok_or(LoopError::Overflow)?;
        }
        self.version = revision;
        self.value = Some(value);
        self.fence = Some((generation, version));
        Ok(revision)
    }
    /// Read the current revision and observation together.
    pub fn read(&self) -> Result<Option<(u64, T)>> {
        Ok(self.value.clone().map(|value| (self.version, value)))
    }
    /// Return cumulative overwrite and rejection counts.
    pub fn stats(&self) -> LatestStats {
        LatestStats {
            overwritten: self.overwritten,
            rejected_old_generation: self.rejected_old_generation,
            rejected_old_version: self.rejected_old_version,
        }
    }
    /// Count accepted revisions between the last seen revision and the current one.
    pub fn hidden_since(&self, seen_revision: u64) -> u64 {
        self.version
            .checked_sub(seen_revision)
            .and_then(|n| n.checked_sub(1))
            .unwrap_or_default()
    }
}
impl Latest<BookSnapshot> {
    /// Publish a newer book and return its slot revision.
    pub fn publish(&mut self, value: BookSnapshot) -> Result<u64> {
        self.store(value, value.generation, value.version)
    }
}
impl Latest<ReferenceSnapshot> {
    /// Publish a newer reference and return its slot revision.
    pub fn publish(&mut self, value: ReferenceSnapshot) -> Result<u64> {
        self.store(value, value.generation, value.version)
    }
}
/// Age classification of an observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Within the fresh window.
    Fresh,
    /// Past the fresh window, with age in milliseconds.
    Aging { age_ms: u64 },
    /// Too old to quote, with age in milliseconds.
    Stale { age_ms: u64 },
    /// Unusable observation.
    Invalid,
}
/// Age thresholds for quoting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreshnessPolicy {
    fresh_ms: u64,
    stale_ms: u64,
}
const NS_PER_MS: u64 = 1_000_000;
impl FreshnessPolicy {
    /// Validate the ordered thresholds and their nanosecond range.
    pub fn new(fresh_ms: u64, stale_ms: u64) -> Result<Self> {
        if fresh_ms == 0 {
            return Err(LoopError::Invalid("fresh_ms must be positive"));
        }
        if fresh_ms >= stale_ms {
            return Err(LoopError::Invalid("fresh_ms must be below stale_ms"));
        }
        stale_ms
            .checked_mul(NS_PER_MS)
            .ok_or(LoopError::Invalid("stale_ms too large"))?;
        Ok(Self { fresh_ms, stale_ms })
    }
    /// First aging millisecond.
    pub fn fresh_ms(&self) -> u64 {
        self.fresh_ms
    }
    /// First stale millisecond.
    pub fn stale_ms(&self) -> u64 {
        self.stale_ms
    }
}
fn classify(received: MonoNs, now: MonoNs, policy: FreshnessPolicy) -> Result<Freshness> {
    let Some(age) = now.0.checked_sub(received.0) else {
        return Ok(Freshness::Invalid);
    };
    let fresh = policy
        .fresh_ms
        .checked_mul(NS_PER_MS)
        .ok_or(LoopError::Overflow)?;
    let stale = policy
        .stale_ms
        .checked_mul(NS_PER_MS)
        .ok_or(LoopError::Overflow)?;
    if age < fresh {
        return Ok(Freshness::Fresh);
    }
    let age_ms = age.checked_div(NS_PER_MS).ok_or(LoopError::Overflow)?;
    Ok(if age < stale {
        Freshness::Aging { age_ms }
    } else {
        Freshness::Stale { age_ms }
    })
}
impl BookSnapshot {
    /// Tradable, with at least one side, every price in 1..=9999, and no crossed or locked touch.
    pub(crate) fn is_quotable(&self) -> bool {
        self.tradable
            && (self.top.bid.is_some() || self.top.ask.is_some())
            && !matches!((self.top.bid, self.top.ask), (Some((bid, _)), Some((ask, _))) if bid >= ask)
            && [self.top.bid, self.top.ask]
                .into_iter()
                .flatten()
                .all(|(price, _)| (1..=9999).contains(&price.pips()))
    }
}
/// Classify the book at the supplied time.
pub fn classify_book(
    book: &BookSnapshot,
    now: MonoNs,
    policy: FreshnessPolicy,
) -> Result<Freshness> {
    if !book.is_quotable() {
        return Ok(Freshness::Invalid);
    }
    classify(book.received, now, policy)
}
/// Classify the reference at the supplied time.
pub fn classify_reference(
    reference: &ReferenceSnapshot,
    now: MonoNs,
    policy: FreshnessPolicy,
) -> Result<Freshness> {
    if reference.price_micros <= 0 {
        return Ok(Freshness::Invalid);
    }
    classify(reference.received, now, policy)
}
