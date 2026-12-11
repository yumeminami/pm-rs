//! Job: Expose the newest book or reference observation.
//! Why: The paired_book_coverage gate stalled independent consumers.
//! Guarantees: Each slot overwrites one value and the shell owns its lock.
//! Failure: Invalid or stale observations stop quoting.
//! Rejected: Waiting for all instruments to update together.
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
}
impl<T: Clone> Latest<T> {
    /// Create an empty slot at revision zero.
    pub fn new() -> Self {
        Self {
            value: None,
            version: 0,
        }
    }
    /// Replace the observation and return its revision.
    pub fn publish(&mut self, _value: T) -> Result<u64> {
        Err(LoopError::Unimplemented("latest::publish"))
    }
    /// Read the current revision and observation together.
    pub fn read(&self) -> Result<Option<(u64, T)>> {
        Err(LoopError::Unimplemented("latest::read"))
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
    /// Fresh window in milliseconds.
    pub fresh_ms: u64,
    /// Stale threshold in milliseconds.
    pub stale_ms: u64,
}
/// Classify the book at the supplied time.
pub fn classify_book(
    _book: &BookSnapshot,
    _now: MonoNs,
    _policy: FreshnessPolicy,
) -> Result<Freshness> {
    Err(LoopError::Unimplemented("latest::classify_book"))
}
/// Classify the reference at the supplied time.
pub fn classify_reference(
    _reference: &ReferenceSnapshot,
    _now: MonoNs,
    _policy: FreshnessPolicy,
) -> Result<Freshness> {
    Err(LoopError::Unimplemented("latest::classify_reference"))
}
