//! Job: Track settled balances, inflight fills and working orders.
//! Why: Blocking on settlement hides exposure while another quote is priced.
//! Guarantees: Quote exposure allows soft release while risk retains the reservation.
//! Failure: Reconcile uncertain orders by hash and hold their risk.
//! Rejected: Releasing risk on a cancel request alone.
//! Design: DESIGN.md section 14.4

use crate::error::{LoopError, Result};
use crate::latest::MonoNs;
use alloc::{collections::BTreeMap, vec::Vec};
use pm_ledger::ExecutionKey;
use pm_types::{InstrumentId, Micros, Price, Qty, Side};
/// Stable order identity for reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OrderRef {
    /// Order digest.
    pub hash: [u8; 32],
}
/// Settlement progress for a booked execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillStatus {
    /// Execution observed.
    Booked,
    /// Execution included for settlement.
    Included,
    /// Settlement complete.
    Final,
    /// Settlement attempt pending retry.
    Retrying,
    /// Settlement attempt ended in failure.
    Failed,
}
/// Working quantity and cancellation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenOrder {
    /// Order digest.
    pub order: OrderRef,
    /// Traded instrument.
    pub instrument: InstrumentId,
    /// Working side.
    pub side: Side,
    /// Limit price.
    pub price: Price,
    /// Unfilled quantity.
    pub remaining: Qty,
    /// Time cancellation was requested.
    pub cancel_requested_at: Option<MonoNs>,
}
/// Order or fill observation in journal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerEvent {
    /// Working order observed.
    Placed(OpenOrder),
    /// Execution update keyed for deduplication.
    Fill {
        key: ExecutionKey,
        order: OrderRef,
        status: FillStatus,
        price: Price,
        qty: Qty,
    },
    /// Cancellation initiated.
    CancelRequested { order: OrderRef },
    /// Cancellation acknowledged.
    CancelConfirmed { order: OrderRef },
    /// Order rejected.
    Rejected { order: OrderRef },
    /// Outcome requires reconciliation.
    Unknown { order: OrderRef },
}
/// Journal entry with an explicit local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequencedEvent {
    /// Journal sequence.
    pub seq: u64,
    /// Event time.
    pub at: MonoNs,
    /// Observed change.
    pub event: LedgerEvent,
}
/// Position and cash balances for an instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bucket {
    /// Settled signed micro-shares.
    pub settled_micros: i64,
    /// Signed micro-shares awaiting settlement.
    pub inflight_micros: i64,
    /// Working buy micro-shares.
    pub open_buy_micros: i64,
    /// Working sell micro-shares.
    pub open_sell_micros: i64,
    /// Settled cash.
    pub cash_settled: Micros,
    /// Cash awaiting settlement.
    pub cash_inflight: Micros,
    /// Cash reserved for orders.
    pub cash_reserved: Micros,
}
/// Replay-comparable balances and open orders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerSnapshot {
    /// Balances by instrument.
    pub buckets: BTreeMap<InstrumentId, Bucket>,
    /// Working orders by digest.
    pub orders: BTreeMap<OrderRef, OpenOrder>,
    /// Last applied sequence.
    pub applied_seq: u64,
}
/// Soft release policy for outstanding cancellations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZombiePolicy {
    /// Wait before quote release, normally 1500 milliseconds.
    pub after_ms: u64,
    /// Share released for quoting, normally 80 percent.
    pub quote_release_percent: u8,
}
/// Reservation treatment for an exposure query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposureView {
    /// Apply the policy's soft release.
    Quote,
    /// Hold full reservations until cancellation is confirmed or reconciled.
    Risk,
}
/// Directional exposure bounds in micro-shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exposure {
    /// Maximum long exposure.
    pub worst_long_micros: i64,
    /// Maximum short exposure.
    pub worst_short_micros: i64,
}
/// Effect of applying one event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Event changed ledger state.
    Changed,
    /// Event had already been applied.
    Duplicate,
}
/// Venue observations for reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestView {
    /// Working orders reported by the venue.
    pub open_orders: Vec<OpenOrder>,
    /// Final executions and their order, price and size.
    pub final_fills: Vec<(ExecutionKey, OrderRef, Price, Qty)>,
}
/// Difference between local and venue observations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drift {
    /// Venue order absent locally.
    Orphan(OrderRef),
    /// Local order absent at the venue.
    Missing(OrderRef),
    /// Working quantities disagree.
    QtyMismatch {
        order: OrderRef,
        local: Qty,
        rest: Qty,
    },
    /// Execution absent from the local ledger.
    FillMissing(ExecutionKey),
}
/// In-memory state for quote and risk exposure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DualLedger {
    /// Soft release settings.
    policy: ZombiePolicy,
    /// Replayable ledger state.
    state: LedgerSnapshot,
}
impl DualLedger {
    /// Create an empty ledger before the first journal entry.
    pub fn new(policy: ZombiePolicy) -> Self {
        Self {
            policy,
            state: LedgerSnapshot {
                buckets: BTreeMap::new(),
                orders: BTreeMap::new(),
                applied_seq: 0,
            },
        }
    }
    /// Apply one sequenced observation.
    pub fn apply(&mut self, _event: SequencedEvent) -> Result<Applied> {
        Err(LoopError::Unimplemented("ledger::apply"))
    }
    /// Read directional exposure under the selected policy.
    pub fn exposure(
        &self,
        _instrument: InstrumentId,
        _view: ExposureView,
        _now: MonoNs,
    ) -> Result<Exposure> {
        Err(LoopError::Unimplemented("ledger::exposure"))
    }
    /// Identify outstanding cancellations due for review.
    pub fn tick_zombies(&mut self, _now: MonoNs) -> Result<Vec<OrderRef>> {
        Err(LoopError::Unimplemented("ledger::tick_zombies"))
    }
    /// Compare venue evidence with local state.
    pub fn reconcile(&mut self, _rest: &RestView) -> Result<Vec<Drift>> {
        Err(LoopError::Unimplemented("ledger::reconcile"))
    }
    /// Capture state for replay comparison.
    pub fn snapshot(&self) -> Result<LedgerSnapshot> {
        Err(LoopError::Unimplemented("ledger::snapshot"))
    }
}
