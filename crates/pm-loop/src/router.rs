//! Job: Plan throttled batches of placements and scoped cancels.
//! Why: A serial single in-flight request delayed replacements.
//! Guarantees: Post-only prices respect the current touch and cancels stay within scope.
//! Failure: Unknown legs require reconciliation by hash and never trigger a resend.
//! Rejected: Account-wide cancellation and blind retries.
//! Design: DESIGN.md section 14.5

use crate::error::{LoopError, Result};
use crate::{
    latest::{BookSnapshot, MonoNs},
    ledger::{LedgerSnapshot, OrderRef},
    pricing::TargetQuote,
};
use alloc::vec::Vec;
use pm_types::{InstrumentId, IntentId, OrderType, Price, Qty, RunId, Side};
/// Upper bound on placements per batch.
pub const MAX_PLACE_BATCH: usize = 15;
/// Upper bound on cancellations per batch.
pub const MAX_CANCEL_BATCH: usize = 1000;
/// Batch limits and timing constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouterConfig {
    /// Minimum price change for replacement.
    min_requote_delta_pips: u32,
    /// Minimum interval between sends.
    throttle_ms: u64,
    /// Placement limit per batch.
    max_place_batch: usize,
    /// Cancellation limit per batch.
    max_cancel_batch: usize,
    /// Time budget for a send.
    send_deadline_ms: u64,
}
impl RouterConfig {
    pub fn new(
        min_requote_delta_pips: u32,
        throttle_ms: u64,
        max_place_batch: usize,
        max_cancel_batch: usize,
        send_deadline_ms: u64,
    ) -> Result<Self> {
        if max_place_batch == 0
            || max_place_batch > MAX_PLACE_BATCH
            || max_cancel_batch == 0
            || max_cancel_batch > MAX_CANCEL_BATCH
            || send_deadline_ms == 0
        {
            return Err(LoopError::Invalid("invalid router limits"));
        }
        Ok(Self {
            min_requote_delta_pips,
            throttle_ms,
            max_place_batch,
            max_cancel_batch,
            send_deadline_ms,
        })
    }
    pub fn min_requote_delta_pips(&self) -> u32 {
        self.min_requote_delta_pips
    }
    pub fn throttle_ms(&self) -> u64 {
        self.throttle_ms
    }
    pub fn max_place_batch(&self) -> usize {
        self.max_place_batch
    }
    pub fn max_cancel_batch(&self) -> usize {
        self.max_cancel_batch
    }
    pub fn send_deadline_ms(&self) -> u64 {
        self.send_deadline_ms
    }
}
/// Requested order terms before signing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceIntent {
    /// Placement identity.
    pub intent: IntentId,
    /// Traded instrument.
    pub instrument: InstrumentId,
    /// Order side.
    pub side: Side,
    /// Limit price.
    pub price: Price,
    /// Order size.
    pub qty: Qty,
    /// Time in force.
    pub order_type: OrderType,
    /// Require passive execution.
    pub post_only: bool,
}
/// Run and instruments eligible for cancellation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelScope {
    /// Owning run.
    run: RunId,
    /// Eligible instruments.
    instruments: Vec<InstrumentId>,
}
impl CancelScope {
    /// Define a run scope that requires a nonempty instrument list.
    pub fn new(_run: RunId, _instruments: Vec<InstrumentId>) -> Result<Self> {
        Err(LoopError::Unimplemented("router::cancel_scope_new"))
    }
    /// Select only OrderOrigin::JournalProven orders on this run and its instruments.
    /// Include Prepared, Unknown and UnknownHeld. Foreign orders are ineligible.
    /// An ack after cancel keeps CancelState::Wanted. The next decision cancels
    /// again with a new Cancel record.
    pub fn resolve(&self, _ledger: &LedgerSnapshot) -> Result<Vec<OrderRef>> {
        Err(LoopError::Unimplemented("router::resolve"))
    }
}
/// Batch action for the sending shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Place a group of orders.
    PlaceBatch(Vec<PlaceIntent>),
    /// Cancel identified orders.
    CancelBatch(Vec<OrderRef>),
}
/// Directional change affecting working quotes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// No directional signal.
    None,
    /// Move against the working quote.
    Adverse,
    /// Move in favour of the working quote.
    Favourable,
}
/// Reason for a rejected placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    /// Post-only order would cross the touch.
    WouldCross,
    /// Another rejection reason.
    Other,
}
/// Venue outcome for one batch leg.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegOutcome {
    /// Venue accepted the leg.
    Accepted,
    /// Venue rejected the leg.
    Rejected(RejectReason),
    /// Reconcile by order digest without resending.
    Unknown,
}
/// Borrowed market and order state for one decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecideInput<'a> {
    /// Decision time.
    pub now: MonoNs,
    /// Desired quotes.
    pub targets: &'a [TargetQuote],
    /// Latest books.
    pub books: &'a [BookSnapshot],
    /// Current orders.
    pub ledger: &'a LedgerSnapshot,
    pub scope: &'a CancelScope,
    pub halt: Halt,
    /// Directional signal.
    pub signal: Signal,
}
/// Batch planning and throttle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Router {
    /// Routing limits.
    config: RouterConfig,
    /// Most recent send time.
    last_send: Option<MonoNs>,
}
impl Router {
    /// Prepare a router with the supplied limits.
    pub fn new(config: RouterConfig) -> Result<Self> {
        Ok(Self {
            config,
            last_send: None,
        })
    }
    /// Under Halt::Latched, emit no placements or replacements and cancel only resolve() results.
    pub fn decide(&mut self, _input: &DecideInput<'_>) -> Result<Vec<Command>> {
        Err(LoopError::Unimplemented("router::decide"))
    }
    /// Bind signed order hashes to intents.
    pub fn on_prepared(&mut self, _legs: &[PreparedLeg]) -> Result<()> {
        Err(LoopError::Unimplemented("router::on_prepared"))
    }
    /// Record the outcome of one placement leg.
    pub fn on_outcome(&mut self, _order: OrderRef, _outcome: LegOutcome) -> Result<()> {
        Err(LoopError::Unimplemented("router::on_outcome"))
    }
}
/// Choose a passive price that cannot cross the supplied book.
pub fn clamp_post_only(
    _side: Side,
    _price: Price,
    _book: &BookSnapshot,
    _tick: Price,
) -> Result<Option<Price>> {
    Err(LoopError::Unimplemented("router::clamp_post_only"))
}
/// Journal write failure latches routing to journal-proven cancels only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    Running,
    Latched,
}
/// Sorted hashes of JournalProven orders in the ledger.
pub struct JournalProvenSet {
    hashes: Vec<OrderRef>,
}
impl JournalProvenSet {
    pub fn from_ledger(_ledger: &LedgerSnapshot) -> Result<Self> {
        Err(LoopError::Unimplemented("router::proven_set_from_ledger"))
    }
    #[cfg(test)]
    fn from_hashes(mut hashes: Vec<OrderRef>) -> Self {
        hashes.sort_unstable();
        hashes.dedup();
        Self { hashes }
    }
    fn contains(&self, hash: OrderRef) -> bool {
        self.hashes.binary_search(&hash).is_ok()
    }
}
/// Built only while Halt::Latched for a JournalProven hash.
#[derive(Debug)]
pub struct EmergencyCancelPermit {
    hash: OrderRef,
    _private: (),
}
impl EmergencyCancelPermit {
    pub fn new(halt: Halt, proven: &JournalProvenSet, hash: OrderRef) -> Result<Self> {
        if halt != Halt::Latched {
            return Err(LoopError::Invalid("emergency cancel needs Halt::Latched"));
        }
        if !proven.contains(hash) {
            return Err(LoopError::Invalid(
                "emergency cancel needs a journal-proven hash",
            ));
        }
        Ok(Self { hash, _private: () })
    }
}
/// Build only the cancel-by-hash DELETE body. The permit has no POST or place variant.
pub fn emergency_cancel_body(_permit: EmergencyCancelPermit) -> Result<Vec<u8>> {
    let _hash = _permit.hash;
    Err(LoopError::Unimplemented("router::emergency_cancel_body"))
}
/// Order hash assigned at signing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedLeg {
    pub intent: IntentId,
    pub order: OrderRef,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowResult {
    Accepted,
    Rejected(RejectReason),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyRow {
    pub order: Option<OrderRef>,
    pub result: RowResult,
}
/// Match unique hashes only, never row positions. Missing or duplicate rows,
/// unknown hashes and non-200 replies yield Unknown.
pub fn map_place_reply(
    _legs: &[OrderRef],
    _http_ok: bool,
    _rows: &[ReplyRow],
) -> Result<Vec<(OrderRef, LegOutcome)>> {
    Err(LoopError::Unimplemented("router::map_place_reply"))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    Canceled,
    NotCanceled,
    Unknown,
}
/// Absent hashes and non-200 replies yield Unknown. A retry needs new Cancel records.
pub fn map_cancel_reply(
    _requested: &[OrderRef],
    _http_ok: bool,
    _canceled: &[OrderRef],
    _not_canceled: &[OrderRef],
) -> Result<Vec<(OrderRef, CancelOutcome)>> {
    Err(LoopError::Unimplemented("router::map_cancel_reply"))
}

#[cfg(test)]
mod tests {
    use super::{EmergencyCancelPermit, Halt, JournalProvenSet, LoopError, OrderRef};
    use alloc::vec;
    #[test]
    fn emergency_permit_rules() -> core::result::Result<(), &'static str> {
        let hash = OrderRef { hash: [1; 32] };
        let proven = JournalProvenSet::from_hashes(vec![hash]);
        let other = JournalProvenSet::from_hashes(vec![OrderRef { hash: [2; 32] }]);
        for (halt, set) in [(Halt::Running, &proven), (Halt::Latched, &other)] {
            if !matches!(
                EmergencyCancelPermit::new(halt, set, hash),
                Err(LoopError::Invalid(_))
            ) {
                return Err("invalid emergency permit granted");
            }
        }
        EmergencyCancelPermit::new(Halt::Latched, &proven, hash)
            .map_err(|_| "proven cancel rejected")?;
        Ok(())
    }
}
