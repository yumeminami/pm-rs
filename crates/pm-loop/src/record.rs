//! Job: Describe record durability and ledger recovery.
//! Why: Blocking on settlement or diagnostic logging delays quote decisions.
//! Guarantees: Restart under a new epoch replays ordered events before reconciliation and never sends.
//! The ordered journal preserves fills, replies and outbound intents for attribution.
//! Market-frame, book and quote logs are lossy. Measure gaps in coverage.
//! Acceptance runs require zero drops in the quote and decision logs.
//! Failure: Journal write failure latches the router to cancels by hash of journal-proven orders only.
//! Rejected: Treating lossy observations as durable order history.
//! Design: DESIGN.md section 14.6

use crate::error::{LoopError, Result};
use crate::{
    latency::StageStamps,
    latest::{BookTop, MonoNs},
    ledger::{Epoch, LedgerConfig, LedgerSnapshot, OrderRef, RestView, SequencedEvent, Stamp},
};
use alloc::vec::Vec;
use pm_types::{InstrumentId, Price, Qty, Side};
/// Kind of evidence produced by the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordClass {
    /// Order action before send.
    OutboundIntent,
    /// Reply to an order action.
    VenueReply,
    /// User stream update.
    UserFrame,
    /// Public market update.
    MarketFrame,
    /// Quote decision inputs and targets.
    QuoteSnapshot,
    /// Timing observations.
    StageStamps,
    /// Observed fill data.
    FillObservation,
}
/// Order lifecycle event recorded in the quote log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteEvent {
    /// Order submitted.
    Submit,
    /// Cancellation requested.
    CancelRequest,
    /// Cancellation acknowledged.
    CancelAck,
    /// Placement rejected with the given reason.
    Reject(crate::router::RejectReason),
    /// Fill observed.
    Fill,
}
/// One row per quote event, carrying both order and token identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuoteLogRow {
    /// Lifecycle event.
    pub event: QuoteEvent,
    /// Order identity for attribution.
    pub order: OrderRef,
    /// Quoted token.
    pub instrument: InstrumentId,
    /// Order side.
    pub side: Side,
    /// Event price.
    pub price: Price,
    /// Event quantity.
    pub qty: Qty,
    /// Start of the quote window in seconds.
    pub window_start_s: u64,
    /// T1 through T4 timestamps on submit.
    pub stamps: StageStamps,
    /// Decision-time fair value in parts per trillion, when available.
    pub decision_fair_value_ppt: Option<i64>,
}
/// Best bid, ask and sizes on each book event or at least once every 500 ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BookLogRow {
    /// Observed token.
    pub instrument: InstrumentId,
    /// Local monotonic receive time.
    pub received: MonoNs,
    /// Venue timestamp in milliseconds, when available.
    pub venue_ms: Option<u64>,
    /// Best prices and sizes.
    pub top: BookTop,
}
/// Recording cadence per quoted token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BookLogPolicy {
    /// Zero records every event. A snapshot gap may be at most 500 ms.
    pub max_gap_ms: u64,
}
/// Share of fills in parts per million with a book row for the same token
/// within the tolerance of each of t+1 s, t+3 s and t+5 s, where t is fill time.
/// Supply times for one token. Acceptance requires at least 950000 at 250 ms.
pub fn snapshot_coverage_ppm(
    _fill_times: &[MonoNs],
    _book_times: &[MonoNs],
    _tolerance_ms: u64,
) -> Result<u32> {
    Err(LoopError::Unimplemented("record::snapshot_coverage_ppm"))
}
/// Delivery requirement for a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Durability {
    /// Preserve every record in order.
    OrderedNeverDrop,
    /// Permit drops at bounded capacity.
    LossyBounded,
}
/// Received user stream payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserFrame {
    /// Frame sequence.
    pub seq: u64,
    /// Receive time.
    pub received: Stamp,
    pub decoder_version: u16,
    /// Original payload.
    pub bytes: Vec<u8>,
}
/// Select the durability specified for the record class.
pub fn durability(_class: RecordClass) -> Result<Durability> {
    Err(LoopError::Unimplemented("record::durability"))
}
/// Replay under a new epoch and reconcile available observations. Replay never sends.
pub fn rebuild_ledger(
    _events: &[SequencedEvent],
    _rest: Option<&RestView>,
    _config: LedgerConfig,
    _epoch: Epoch,
) -> Result<LedgerSnapshot> {
    Err(LoopError::Unimplemented("record::rebuild_ledger"))
}
