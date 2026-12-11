//! Job: Compute grid-aligned maker quotes and check taker edge.
//! Why: Crossed post-only rejects waste updates when pricing ignores the touch.
//! Guarantees: Prices use pips and fair values use parts per trillion.
//! Failure: Pull quotes for unusable observations.
//! Rejected: Blocking on settlement before adjusting inventory skew.
//! Design: DESIGN.md section 14.3

use crate::error::{
    LoopError::{Invalid, Overflow},
    Result,
};
use crate::latest::{BookSnapshot, Freshness, MonoNs};
use pm_types::{InstrumentId, Price, Qty};
/// Market and inventory inputs for one decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricingInput {
    /// Fair value in parts per trillion.
    pub fair_value_ppt: i64,
    /// Time of the fair value estimate, retained for audit.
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
pub struct PricingSpec {
    /// Minimum price increment.
    pub tick: Price,
    /// Size of one quote.
    pub quote_qty: Qty,
    /// Baseline half spread in pips.
    pub base_half_spread_pips: u32,
    /// Price adjustment per inventory unit. Zero disables inventory skew.
    pub skew_pips_per_unit: u32,
    /// Micro-shares per inventory unit.
    pub skew_unit_micros: i64,
    /// Maximum inventory adjustment. Zero disables inventory skew.
    pub max_skew_pips: u32,
    /// Extra spread for aging data.
    pub aging_widen_pips: u32,
    /// Position limit in micro-shares.
    pub max_position_micros: i64,
    /// Final phase starts with this many seconds left. Values above 300 include the entire 300-second window.
    pub last_phase_secs: u32,
    /// Permit quotes during the final phase.
    pub quote_in_last_phase: bool,
    /// Always withdraw at or below this many seconds left.
    pub pull_before_expiry_secs: u32,
}
/// Validated pricing configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricingParams(PricingSpec);
impl PricingParams {
    /// Check units, order precision, limits and expiry thresholds.
    pub fn new(spec: PricingSpec) -> Result<Self> {
        if !(1..=9999).contains(&spec.tick.pips()) {
            return Err(Invalid("tick out of range"));
        }
        if spec.quote_qty.micros() <= 0 || spec.quote_qty.validate_order_size().is_err() {
            return Err(Invalid("invalid quote quantity"));
        }
        if spec.base_half_spread_pips == 0
            || !matches!(
                spec.base_half_spread_pips
                    .checked_add(spec.aging_widen_pips),
                Some(1..=9999)
            )
        {
            return Err(Invalid("half spread out of range"));
        }
        if spec.skew_unit_micros <= 0 || spec.max_skew_pips > 9999 {
            return Err(Invalid("invalid skew limits"));
        }
        if spec.max_position_micros <= 0 {
            return Err(Invalid("invalid position limit"));
        }
        if !(1..=spec.last_phase_secs).contains(&spec.pull_before_expiry_secs) {
            return Err(Invalid("invalid pull threshold"));
        }
        Ok(Self(spec))
    }
    /// Return a copy of the validated settings.
    pub fn spec(&self) -> PricingSpec {
        self.0
    }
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
const SCALE: i64 = 1_000_000_000_000;
const PIP: i128 = 100_000_000;

fn fair_value(ppt: i64) -> Result<i128> {
    if (0..=SCALE).contains(&ppt) {
        Ok(i128::from(ppt))
    } else {
        Err(Invalid("fair value out of range"))
    }
}
fn mul(a: i128, b: i128) -> Result<i128> {
    a.checked_mul(b).ok_or(Overflow)
}
fn add(a: i128, b: i128) -> Result<i128> {
    a.checked_add(b).ok_or(Overflow)
}
fn sub(a: i128, b: i128) -> Result<i128> {
    a.checked_sub(b).ok_or(Overflow)
}
fn floor(n: i128, d: i128) -> Result<i128> {
    n.checked_div_euclid(d).ok_or(Overflow)
}
// All divisors are positive. Euclidean remainder also rounds negative prices correctly.
fn ceil(n: i128, d: i128) -> Result<i128> {
    add(
        floor(n, d)?,
        i128::from(n.checked_rem_euclid(d).ok_or(Overflow)? != 0),
    )
}
fn price(pips: i128) -> Result<Price> {
    Ok(Price::new(u32::try_from(pips).map_err(|_| Overflow)?))
}

/// The caller supplies the worse of book and reference freshness.
pub fn target_quote(
    input: &PricingInput,
    params: &PricingParams,
    freshness: Freshness,
) -> Result<TargetQuote> {
    let fv = fair_value(input.fair_value_ppt)?;
    let s = params.spec();
    let pulled = TargetQuote {
        instrument: input.book.instrument,
        qty: s.quote_qty,
        bid: None,
        ask: None,
        mode: QuoteMode::Pulled,
    };
    if matches!(freshness, Freshness::Stale { .. } | Freshness::Invalid)
        || !input.book.is_quotable()
        || input.seconds_remaining <= s.pull_before_expiry_secs
        || (input.seconds_remaining <= s.last_phase_secs && !s.quote_in_last_phase)
    {
        return Ok(pulled);
    }
    let (mode, widen) = match freshness {
        Freshness::Aging { .. } => (QuoteMode::Widened, s.aging_widen_pips),
        _ => (QuoteMode::Normal, 0),
    };
    let half = mul(add(s.base_half_spread_pips.into(), widen.into())?, PIP)?;
    let skew = inventory_skew_pips(input.net_position_micros, params)?;
    let reservation = sub(fv, mul(skew.into(), PIP)?)?;
    let tick = i128::from(s.tick.pips());
    // Work in grid indices until the bounds and touch have been applied.
    let grid_ppt = mul(tick, PIP)?;
    let max_grid = floor(9999, tick)?;
    let mut bid = floor(sub(reservation, half)?, grid_ppt)?.min(max_grid);
    let mut ask = ceil(add(reservation, half)?, grid_ppt)?.max(1);
    if let Some((p, _)) = input.book.top.ask {
        bid = bid.min(floor(sub(p.pips().into(), 1)?, tick)?);
    }
    if let Some((p, _)) = input.book.top.bid {
        ask = ask.max(add(floor(p.pips().into(), tick)?, 1)?);
    }
    let bid = (bid >= 1 && input.net_position_micros < s.max_position_micros)
        .then(|| price(mul(bid, tick)?))
        .transpose()?;
    let ask = (ask <= max_grid
        && input.net_position_micros > s.max_position_micros.checked_neg().ok_or(Overflow)?)
    .then(|| price(mul(ask, tick)?))
    .transpose()?;
    if (bid.is_none() && ask.is_none()) || matches!((bid, ask), (Some(b), Some(a)) if b >= a) {
        return Ok(pulled);
    }
    Ok(TargetQuote {
        bid,
        ask,
        mode,
        ..pulled
    })
}
/// Compute the signed inventory adjustment in pips.
pub fn inventory_skew_pips(net_position_micros: i64, params: &PricingParams) -> Result<i32> {
    let s = params.spec();
    let signed = mul(net_position_micros.into(), s.skew_pips_per_unit.into())?
        .checked_div(s.skew_unit_micros.into())
        .ok_or(Overflow)?;
    let cap = i128::from(s.max_skew_pips);
    i32::try_from(signed.clamp(cap.checked_neg().ok_or(Overflow)?, cap)).map_err(|_| Overflow)
}
/// Compare floored value to rounded-up cost, fee and required edge in cash micros.
pub fn taker_edge_ok(
    fair_value_ppt: i64,
    ask: Price,
    qty: Qty,
    fee_rate_ppm: u32,
    required_edge_ppm: i64,
) -> Result<bool> {
    let fv = fair_value(fair_value_ppt)?;
    let p = i128::from(ask.pips());
    let q = i128::from(qty.micros());
    if !(1..=9999).contains(&p) || q <= 0 {
        return Err(Invalid("invalid ask or quantity"));
    }
    if fee_rate_ppm > 1_000_000 || !(0..=1_000_000).contains(&required_edge_ppm) {
        return Err(Invalid("rate out of range"));
    }
    let value = floor(mul(q, fv)?, SCALE.into())?;
    let notional = mul(q, p)?;
    let cost = ceil(notional, 10_000)?;
    let fee = ceil(
        mul(mul(notional, fee_rate_ppm.into())?, sub(10_000, p)?)?,
        100_000_000_000_000,
    )?;
    let edge = ceil(mul(cost, required_edge_ppm.into())?, 1_000_000)?;
    Ok(value > add(add(cost, fee)?, edge)?)
}
