//! Job: Describe simulated queue fills and later fair-value markout.
//! Why: Crossed post-only rejects make optimistic fill counts unreliable.
//! Guarantees: Requoting resets queue position. Freeze the model before the run.
//! Use the conservative queue-position model for acceptance and report the optimistic model alongside it.
//! A simulated order stays fillable until its cancel is acknowledged.
//! Failure: Insufficient conservative evidence keeps quoting disabled.
//! Rejected: Approving a strategy from optimistic fills alone.
//! Design: DESIGN.md section 14.8. The analysis scripts named in docs/evidence/pm-loop/METRIC_SPEC.md
//! compute verdict statistics offline using a cluster bootstrap by window and Holm correction.

use crate::error::{LoopError, Result};
use crate::{latest::MonoNs, ledger::OrderRef};
use alloc::{collections::BTreeMap, vec::Vec};
use pm_types::{Price, Qty, Side};
/// Queue assumptions for simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillModel {
    /// Model fills without the conservative queue penalty.
    Optimistic,
    /// Account for volume ahead of the order.
    Conservative,
}
/// Simulated order waiting at a price level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestingOrder {
    /// Order identity.
    pub order: OrderRef,
    /// Resting side.
    pub side: Side,
    /// Resting price.
    pub price: Price,
    /// Order quantity.
    pub qty: Qty,
    /// Micro-shares ahead in the queue.
    pub queue_ahead_micros: i64,
    /// Placement time.
    pub placed: MonoNs,
}
/// Trade visible to the simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicTrade {
    /// Execution price.
    pub price: Price,
    /// Executed size.
    pub qty: Qty,
    /// Observation time.
    pub at: MonoNs,
}
/// Execution attributed to a simulated order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimFill {
    /// Resting order identity.
    pub order: OrderRef,
    /// Simulated execution price.
    pub price: Price,
    /// Filled size.
    pub qty: Qty,
    /// Fill time.
    pub at: MonoNs,
    /// Model that produced the fill.
    pub model: FillModel,
}
/// Queue model and resting order state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillTracker {
    /// Active queue assumptions.
    model: FillModel,
    /// Orders eligible for simulated fills.
    resting: BTreeMap<OrderRef, RestingOrder>,
}
impl FillTracker {
    /// Start a simulation with an empty queue.
    pub fn new(model: FillModel) -> Self {
        Self {
            model,
            resting: BTreeMap::new(),
        }
    }
    /// Enter a resting order into the simulation.
    pub fn place(&mut self, _order: RestingOrder) -> Result<()> {
        Err(LoopError::Unimplemented("fillmodel::place"))
    }
    /// Replace an order and reset its queue position.
    pub fn requote(&mut self, _order: RestingOrder) -> Result<()> {
        Err(LoopError::Unimplemented("fillmodel::requote"))
    }
    /// Remove eligibility on ack. Until then trades may still fill the order.
    pub fn cancel_acked(&mut self, _order: OrderRef) -> Result<()> {
        Err(LoopError::Unimplemented("fillmodel::cancel_acked"))
    }
    /// Determine simulated executions for one public trade.
    pub fn on_trade(&mut self, _trade: PublicTrade) -> Result<Vec<SimFill>> {
        Err(LoopError::Unimplemented("fillmodel::on_trade"))
    }
}
/// Markout measurement interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Horizon {
    /// One second.
    S1,
    /// Three seconds.
    S3,
    /// Five seconds.
    S5,
    /// At settlement.
    Settlement,
}
/// Measure side-adjusted markout in parts per trillion.
pub fn markout_ppt(_side: Side, _fill_price: Price, _fair_value_later_ppt: i64) -> Result<i64> {
    Err(LoopError::Unimplemented("fillmodel::markout_ppt"))
}
/// Measure signed distance from the touch in pips.
pub fn quote_distance_pips(_side: Side, _our_price: Price, _touch: Price) -> Result<i32> {
    Err(LoopError::Unimplemented("fillmodel::quote_distance_pips"))
}
/// Fill and markout totals for one model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FillStats {
    /// Orders placed.
    pub placed: u64,
    /// Orders receiving fills.
    pub filled_orders: u64,
    /// Cumulative filled micro-shares.
    pub filled_qty_micros: i64,
    /// Markout sums at one, three and five seconds and settlement.
    pub markout_sum_ppt: [i128; 4],
    /// Observation counts in the same horizon order.
    pub markout_count: [u64; 4],
}
/// Statistics for both queue assumptions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SideBySide {
    /// Statistics used for acceptance.
    pub conservative: FillStats,
    /// Comparison statistics.
    pub optimistic: FillStats,
}
/// Phase measured in seconds from window start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell {
    /// From 0 inclusive to 240 exclusive.
    First240,
    /// From 240 through 300 inclusive.
    Last60,
}
/// Observed sample for a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellCounts {
    /// Number of fills in the cell.
    pub fills: u64,
    /// Distinct windows contributing fills.
    pub windows: u64,
}
/// First240 needs at least 400 maker fills and 80 windows per asset.
/// Last60 needs at least 150 fills and 50 windows. Below either minimum the verdict is INCONCLUSIVE.
pub fn min_n_met(_cell: Cell, _counts: CellCounts) -> Result<bool> {
    Err(LoopError::Unimplemented("fillmodel::min_n_met"))
}
