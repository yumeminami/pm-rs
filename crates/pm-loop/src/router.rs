//! Job: Plan throttled batches of placements and scoped cancels.
//! Why: A serial single in-flight request delayed replacements.
//! Guarantees: Post-only prices respect the current touch and cancels stay within scope.
//! Failure: Unknown legs require reconciliation by hash and never trigger a resend.
//! Rejected: Account-wide cancellation and blind retries.
//! Design: DESIGN.md section 14.5

use crate::error::{LoopError, Result};
use crate::{
    latest::{BookSnapshot, MonoNs},
    ledger::{LedgerSnapshot, OpenOrder, OrderRef},
    pricing::TargetQuote,
};
use alloc::vec::Vec;
use pm_types::{InstrumentId, IntentId, OrderType, Price, Qty, RunId, Side};
/// Upper bound on placements per batch.
pub const MAX_PLACE_BATCH: usize = 15;
/// Batch limits and timing constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouterConfig {
    /// Minimum price change for replacement.
    pub min_requote_delta_pips: u32,
    /// Minimum interval between sends.
    pub throttle_ms: u64,
    /// Placement limit per batch.
    pub max_place_batch: usize,
    /// Cancellation limit per batch.
    pub max_cancel_batch: usize,
    /// Time budget for a send.
    pub send_deadline_ms: u64,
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
        Err(LoopError::Unimplemented("router::new"))
    }
    /// Select eligible working orders from the snapshot.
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
    /// Cancel working orders within the scope.
    CancelScoped(CancelScope),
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
    pub working: &'a [OpenOrder],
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
    pub fn new(_config: RouterConfig) -> Result<Self> {
        Err(LoopError::Unimplemented("router::new"))
    }
    /// Plan commands from targets and current orders.
    pub fn decide(&mut self, _input: &DecideInput<'_>) -> Result<Vec<Command>> {
        Err(LoopError::Unimplemented("router::decide"))
    }
    /// Record the outcome of one placement leg.
    pub fn on_outcome(&mut self, _intent: IntentId, _outcome: LegOutcome) -> Result<()> {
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
