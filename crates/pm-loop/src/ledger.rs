//! Job: Track settled balances, inflight fills and working orders.
//! Why: Blocking on settlement hides exposure while another quote is priced.
//! Guarantees: Prepared reserves position and cash in both views before send. REST absence is never proof.
//! Ledger ordinals start at one and advance without gaps.
//! Failure: Illegal transitions return LoopError::Invalid and leave state unchanged.
//! Rejected: Releasing risk on a cancel request alone.
//! Design: DESIGN.md section 14.4

use crate::error::{LoopError, Result};
use crate::latest::MonoNs;
use alloc::{collections::BTreeMap, vec::Vec};
use pm_ledger::ExecutionKey;
use pm_types::{InstrumentId, Micros, Price, Qty, RunId, Side};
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
/// Boot identity of the process producing a monotonic timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epoch(pub u64);
/// The clock restarts on reboot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub epoch: Epoch,
    pub at: MonoNs,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liquidity {
    Maker,
    Taker,
}
/// Only a committed preparation proves ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderOrigin {
    JournalProven { run: RunId, prepared_seq: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderPhase {
    /// Committed, possibly in flight, awaiting acknowledgement.
    Prepared,
    Accepted,
    Unknown,
    UnknownHeld,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelState {
    None,
    Wanted,
    Requested(Stamp),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenOrder {
    pub order: OrderRef,
    pub origin: OrderOrigin,
    pub phase: OrderPhase,
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub remaining: Qty,
    pub matched_micros: i64,
    pub cancel: CancelState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerEvent {
    /// Reserve at commit receipt before the send.
    Prepared {
        order: OrderRef,
        run: RunId,
        instrument: InstrumentId,
        side: Side,
        price: Price,
        qty: Qty,
    },
    /// Acknowledged or found live by hash.
    Accepted {
        order: OrderRef,
    },
    /// Proven rejection releases the reservation.
    Rejected {
        order: OrderRef,
    },
    /// Proof that no send occurred releases the reservation.
    ProvenUnsent {
        order: OrderRef,
    },
    Fill {
        key: ExecutionKey,
        order: OrderRef,
        instrument: InstrumentId,
        side: Side,
        status: FillStatus,
        price: Price,
        qty: Qty,
        /// Quote-currency micros (Micros cash units). Positive pays a fee, negative receives a rebate.
        fee_micros: i64,
        liquidity: Liquidity,
    },
    CancelWanted {
        order: OrderRef,
    },
    CancelRequested {
        order: OrderRef,
        at: Stamp,
    },
    CancelConfirmed {
        order: OrderRef,
    },
    Unknown {
        order: OrderRef,
    },
    UnknownHeld {
        order: OrderRef,
    },
}
/// Contiguous ledger ordinal from one. Apply requires seq == applied_seq + 1.
/// A replayed prefix (seq <= applied_seq) returns Applied::Duplicate. A gap returns LoopError::Invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequencedEvent {
    pub seq: u64,
    pub event: LedgerEvent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub settled_micros: i64,
    pub inflight_micros: i64,
    pub open_buy_micros: i64,
    pub open_sell_micros: i64,
}
/// One account-level cash pool shared by all instruments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CashBucket {
    pub settled: Micros,
    pub inflight: Micros,
    pub reserved: Micros,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerSnapshot {
    pub buckets: BTreeMap<InstrumentId, Bucket>,
    pub cash: CashBucket,
    pub orders: BTreeMap<OrderRef, OpenOrder>,
    pub applied_seq: u64,
    pub epoch: Epoch,
}
/// Soft release applies only to quote exposure. A cancel from an earlier epoch has
/// unknown age and receives no soft release until a lookup by hash or REST proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZombiePolicy {
    after_ms: u64,
    quote_release_percent: u8,
}
impl ZombiePolicy {
    pub fn new(after_ms: u64, quote_release_percent: u8) -> Result<Self> {
        if after_ms == 0 || quote_release_percent > 100 {
            return Err(LoopError::Invalid("invalid zombie policy"));
        }
        Ok(Self {
            after_ms,
            quote_release_percent,
        })
    }
    pub fn after_ms(&self) -> u64 {
        self.after_ms
    }
    pub fn quote_release_percent(&self) -> u8 {
        self.quote_release_percent
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerConfig {
    pub zombie: ZombiePolicy,
    /// Strategy budget bounding the shared cash pool.
    pub cash_budget: Micros,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestOrderStatus {
    Live,
    Matched,
    Canceled,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestOrder {
    pub order: OrderRef,
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub original: Qty,
    pub size_matched_micros: i64,
    pub status: RestOrderStatus,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashLookup {
    Found(RestOrder),
    /// For 404, null, empty, malformed or invalid replies, retain state and query again.
    Inconclusive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestTrade {
    pub key: ExecutionKey,
    pub order: OrderRef,
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub qty: Qty,
    pub fee_micros: i64,
    pub liquidity: Liquidity,
    pub status: FillStatus,
}
/// Listings lag acceptance. Absence proves nothing. Only Found by hash closes or adopts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestView {
    pub listed: Vec<RestOrder>,
    pub looked_up: Vec<(OrderRef, HashLookup)>,
    pub trades: Vec<RestTrade>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drift {
    /// Trigger a lookup without closing the order.
    NotListed(OrderRef),
    MatchedMismatch {
        order: OrderRef,
        local_micros: i64,
        rest_micros: i64,
    },
    FillMissing(ExecutionKey),
    FillStatusChanged(ExecutionKey),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileReport {
    pub drift: Vec<Drift>,
    pub requery: Vec<OrderRef>,
    pub foreign_open: u32,
    pub foreign_trades: u32,
}
/// Reconnect and zombie timeout reconcile immediately. Periodic sweeps run in the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconcileTrigger {
    Periodic,
    Reconnect,
    ZombieTimeout,
    UnknownOrder,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DualLedger {
    config: LedgerConfig,
    state: LedgerSnapshot,
}
impl DualLedger {
    pub fn new(config: LedgerConfig, epoch: Epoch) -> Result<Self> {
        if config.cash_budget.micros() < 0 {
            return Err(LoopError::Invalid("negative cash budget"));
        }
        let zero = Micros::new(0);
        Ok(Self {
            config,
            state: LedgerSnapshot {
                buckets: BTreeMap::new(),
                cash: CashBucket {
                    settled: zero,
                    inflight: zero,
                    reserved: zero,
                },
                orders: BTreeMap::new(),
                applied_seq: 0,
                epoch,
            },
        })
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
    /// Absence never closes or releases. Only HashLookup::Found with matching instrument,
    /// side, price and size closes on Canceled or Matched. Live adopts the order.
    /// Trades advance fills by ExecutionKey. Count foreign orders and trades without storing them.
    pub fn reconcile(&mut self, _rest: &RestView) -> Result<ReconcileReport> {
        Err(LoopError::Unimplemented("ledger::reconcile"))
    }
    /// Capture state for replay comparison.
    pub fn snapshot(&self) -> Result<LedgerSnapshot> {
        Err(LoopError::Unimplemented("ledger::snapshot"))
    }
    /// After restart, older cancel stamps retain unknown age.
    pub fn begin_epoch(&mut self, _epoch: Epoch) -> Result<()> {
        Err(LoopError::Unimplemented("ledger::begin_epoch"))
    }
    /// Shared budget minus reserved cash and inflight cost.
    pub fn cash_headroom(&self, _view: ExposureView, _now: MonoNs) -> Result<Micros> {
        Err(LoopError::Unimplemented("ledger::cash_headroom"))
    }
    /// Unknown or UnknownHeld blocks this instrument and side.
    pub fn risk_blocked(&self, _instrument: InstrumentId, _side: Side) -> Result<bool> {
        Err(LoopError::Unimplemented("ledger::risk_blocked"))
    }
    /// List orders with unresolved outcomes.
    pub fn unknown_orders(&self) -> Result<Vec<OrderRef>> {
        Err(LoopError::Unimplemented("ledger::unknown_orders"))
    }
}
