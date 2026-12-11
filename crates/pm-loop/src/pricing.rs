//! Job: Describe fair-value quotes and inventory skew.
//! Why: Crossed post-only rejects waste updates when pricing ignores the touch.
//! Guarantees: Prices use pips and fair values use parts per trillion.
//! Failure: Pull quotes for unusable observations.
//! Rejected: Blocking on settlement before adjusting inventory skew.
//! Design: DESIGN.md section 14.3

use crate::error::{LoopError, Result};
use crate::latest::{BookSnapshot, Freshness, MonoNs};
use pm_types::{InstrumentId, Price, Qty};
/// Market and inventory inputs for one decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricingInput {
    /// Fair value in parts per trillion.
    pub fair_value_ppt: i64,
    /// Time of the fair value estimate.
    pub fair_value_at: MonoNs,
    /// Seconds left until expiry.
    pub seconds_remaining: u32,
    /// Signed inventory in micro-shares.
    pub net_position_micros: i64,
    /// Book used for pricing.
    pub book: BookSnapshot,
}
/// Quote size, spread and inventory limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricingParams {
    /// Minimum price increment.
    pub tick: Price,
    /// Size of one quote.
    pub quote_qty: Qty,
    /// Baseline half spread in pips.
    pub base_half_spread_pips: u32,
    /// Price adjustment per inventory unit.
    pub skew_pips_per_unit: u32,
    /// Micro-shares per inventory unit.
    pub skew_unit_micros: i64,
    /// Maximum inventory adjustment.
    pub max_skew_pips: u32,
    /// Extra spread for aging data.
    pub aging_widen_pips: u32,
    /// Position limit in micro-shares.
    pub max_position_micros: i64,
}
/// Quoting response to market conditions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteMode {
    /// Use the baseline spread.
    Normal,
    /// Increase the spread.
    Widened,
    /// Withdraw quotes.
    Pulled,
}
/// Desired prices and size for one instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetQuote {
    /// Instrument to quote.
    pub instrument: InstrumentId,
    /// Desired buy price.
    pub bid: Option<Price>,
    /// Desired sell price.
    pub ask: Option<Price>,
    /// Size per active side.
    pub qty: Qty,
    /// Selected quoting response.
    pub mode: QuoteMode,
}
/// Compute targets using the classified book.
pub fn target_quote(
    _input: &PricingInput,
    _params: &PricingParams,
    _freshness: Freshness,
) -> Result<TargetQuote> {
    Err(LoopError::Unimplemented("pricing::target_quote"))
}
/// Compute the signed inventory adjustment in pips.
pub fn inventory_skew_pips(_net_position_micros: i64, _params: &PricingParams) -> Result<i32> {
    Err(LoopError::Unimplemented("pricing::inventory_skew_pips"))
}
/// Check that fair value exceeds the ask plus taker fees and required edge for FAK.
/// Fee in quote-currency micros = shares x rate x p x (1 - p).
/// Rate is in parts per million (0.05 = 50_000). Required edge is ppm of notional.
pub fn taker_edge_ok(
    _fair_value_ppt: i64,
    _ask: Price,
    _qty: Qty,
    _fee_rate_ppm: u32,
    _required_edge_ppm: i64,
) -> Result<bool> {
    Err(LoopError::Unimplemented("pricing::taker_edge_ok"))
}
