//! Current Binance-driven Dual MM / WVM paper quote and risk admission.
//! The caller evaluates lanes in source order and applies each accepted effect.
use super::{Book, Context};
use crate::strategy::{
    add, div, mul, room, sub, Error, Limits, Outcome, PaperAction, PaperRole, Portfolio, Result,
    SCALE,
};
use pm_types::Side;

const PIP: i128 = 100_000_000;
const CENT_SHARE: i64 = 10_000;
const EXTRA_TAKER_FEE_PPT: i128 = 1_000_000;
pub const WVM_START_MS: u64 = 30_000;

fn taker_cost_ppt(price: i128, fee_rate_ppm: u32) -> Result<i128> {
    let fee = div(
        mul(mul(fee_rate_ppm.into(), price)?, sub(10_000, price)?)?,
        100,
    )?;
    add(mul(price, PIP)?, fee)
}

pub fn paper_mm_unit_cost(price: u32, role: PaperRole, fee_rate_ppm: u32) -> Result<i64> {
    if !(1..10_000).contains(&price) || fee_rate_ppm > 1_000_000 {
        return Err(Error::Range);
    }
    let unit = match role {
        PaperRole::Maker => mul(price.into(), PIP)?,
        PaperRole::Taker => add(
            taker_cost_ppt(price.into(), fee_rate_ppm)?,
            EXTRA_TAKER_FEE_PPT,
        )?,
    };
    i64::try_from(unit).map_err(|_| Error::Overflow)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaperMmStrategy {
    DualMm,
    Wvm,
}

#[derive(Clone, Copy, Debug)]
pub struct PaperMmProfile {
    pub strategy: PaperMmStrategy,
    pub wvm_start_ms: Option<u64>,
    pub delta_ppt: i64,
    pub min_maker_edge_ppt: i64,
    pub min_taker_edge_ppt: i64,
    pub base_qty_micros: i64,
    pub initial_cash_micros: i64,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug)]
pub struct PaperMmLane {
    pub context: Context,
    pub book: Book,
    pub bbo_at_ms: u64,
    pub tick_pips: u32,
    pub minimum_micros: i64,
    pub fee_rate_ppm: u32,
    pub credits_micros: i64,
    pub elapsed_ms: u64,
    pub taker_taken: bool,
}

pub fn paper_mm_signal(
    lane: PaperMmLane,
    profile: PaperMmProfile,
    portfolio: Portfolio<'_>,
    role: PaperRole,
) -> Result<Option<PaperAction>> {
    paper_mm_signal_with_reason(lane, profile, portfolio, role).map(|(action, _)| action)
}

pub fn paper_mm_signal_with_reason(
    lane: PaperMmLane,
    profile: PaperMmProfile,
    portfolio: Portfolio<'_>,
    role: PaperRole,
) -> Result<(Option<PaperAction>, &'static str)> {
    let context = lane.context;
    let limits = profile.limits;
    portfolio.check(limits)?;
    lane.book.check()?;
    if !(1..10_000).contains(&lane.tick_pips)
        || lane.minimum_micros <= 0
        || profile.base_qty_micros <= 0
        || profile.initial_cash_micros < 0
        || lane.credits_micros < 0
        || profile
            .wvm_start_ms
            .is_some_and(|start| start >= WVM_START_MS)
        || lane.fee_rate_ppm > 1_000_000
        || [
            profile.delta_ppt,
            profile.min_maker_edge_ppt,
            profile.min_taker_edge_ppt,
        ]
        .into_iter()
        .any(|value| !(0..=SCALE).contains(&i128::from(value)))
    {
        return Err(Error::Range);
    }
    let wvm = profile.strategy == PaperMmStrategy::Wvm;
    if lane.bbo_at_ms > context.now_ms || context.now_ms.saturating_sub(lane.bbo_at_ms) > 2_000 {
        return Ok((None, "stale_bbo"));
    }
    let start = profile.wvm_start_ms.unwrap_or(WVM_START_MS);
    if (wvm && !(start..=270_000).contains(&lane.elapsed_ms))
        || (!wvm && lane.elapsed_ms >= 300_000)
    {
        return Ok((None, "outside_quote_window"));
    }
    if role == PaperRole::Taker && (!wvm || lane.taker_taken) {
        return Ok((None, "taker_unavailable"));
    }
    let Some(fair) = context.fair_value()? else {
        return Ok((None, "fair_value_unavailable"));
    };
    let (Some(bid), Some(ask)) = (lane.book.bid_pips, lane.book.ask_pips) else {
        return Ok((None, "incomplete_book"));
    };
    let proposed = if role == PaperRole::Maker {
        let local = portfolio.position(context.market)?;
        let net = sub(local.up_micros.into(), local.down_micros.into())?;
        let directional = if context.outcome == Outcome::Up {
            net
        } else {
            sub(0, net)?
        };
        let raw_skew = div(
            mul(directional, 10_000_000_000)?,
            limits.market_net_micros.into(),
        )?;
        let skew = raw_skew.clamp(-10_000_000_000, 10_000_000_000);
        let raw = sub(sub(fair, profile.delta_ppt.into())?, skew)?;
        let capped = raw
            .min(mul(ask.saturating_sub(lane.tick_pips).into(), PIP)?)
            .min(mul(bid.into(), PIP)?);
        let tick = mul(lane.tick_pips.into(), PIP)?;
        let price = mul(div(capped, tick)?, lane.tick_pips.into())?;
        let unit = mul(price, PIP)?;
        if price <= 0 {
            return Ok((None, "maker_price_below_tick"));
        }
        if sub(fair, unit)? < i128::from(profile.min_maker_edge_ppt) {
            return Ok((None, "maker_edge"));
        }
        (price, unit, "maker_signal")
    } else {
        let price = i128::from(ask);
        let unit = taker_cost_ppt(price, lane.fee_rate_ppm)?;
        if !ask.is_multiple_of(lane.tick_pips) {
            return Ok((None, "taker_price_off_grid"));
        }
        if sub(fair, unit)? < i128::from(profile.min_taker_edge_ppt) {
            return Ok((None, "taker_edge"));
        }
        (price, add(unit, EXTRA_TAKER_FEE_PPT)?, "taker_signal")
    };
    // `room` interprets realized cash relative to its exposure cap. Convert the
    // current paper policy's independent starting cash and rebate credits.
    let cash = add(
        add(
            profile.initial_cash_micros.into(),
            lane.credits_micros.into(),
        )?,
        portfolio.realized_micros.into(),
    )?;
    let cash_difference = sub(
        cash.min(limits.total_cost_micros.into()),
        limits.total_cost_micros.into(),
    )?;
    let adjusted = Portfolio {
        realized_micros: i64::try_from(cash_difference).map_err(|_| Error::Overflow)?,
        ..portfolio
    };
    let quantity = room(
        adjusted,
        context.market,
        context.outcome,
        context.now_ms,
        i64::try_from(proposed.1).map_err(|_| Error::Overflow)?,
        profile.base_qty_micros,
        limits,
        None,
    )?;
    let quantity = quantity.saturating_sub(quantity.checked_rem(CENT_SHARE).ok_or(Error::Range)?);
    if quantity < lane.minimum_micros {
        return Ok((None, "size_below_minimum"));
    }
    Ok((
        Some(PaperAction {
            outcome: context.outcome,
            side: Side::Buy,
            price_pips: u32::try_from(proposed.0).map_err(|_| Error::Overflow)?,
            size_micros: quantity,
            role,
            reason: proposed.2,
        }),
        "quote",
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[allow(clippy::disallowed_macros, reason = "Unit test assertions")]
mod tests {
    use super::*;
    use crate::strategy::Position;

    fn defaults(strategy: PaperMmStrategy) -> (PaperMmProfile, PaperMmLane) {
        (
            PaperMmProfile {
                strategy,
                wvm_start_ms: None,
                delta_ppt: 10_000_000_000,
                min_maker_edge_ppt: 10_000_000_000,
                min_taker_edge_ppt: 20_000_000_000,
                base_qty_micros: 5_000_000,
                initial_cash_micros: 5_000_000_000,
                limits: Limits {
                    market_net_micros: 20_000_000,
                    market_cost_micros: 100_000_000,
                    total_net_micros: 40_000_000,
                    total_cost_micros: 200_000_000,
                },
            },
            PaperMmLane {
                context: Context {
                    market: 1,
                    outcome: Outcome::Up,
                    now_ms: 40_000,
                    fair_value_ppt: Some(600_000_000_000),
                    fair_value_at_ms: 39_000,
                },
                book: Book {
                    bid_pips: Some(5900),
                    ask_pips: Some(6000),
                    ..Book::default()
                },
                bbo_at_ms: 39_500,
                tick_pips: 100,
                minimum_micros: 5_000_000,
                fee_rate_ppm: 50_000,
                credits_micros: 0,
                elapsed_ms: 40_000,
                taker_taken: false,
            },
        )
    }

    #[test]
    fn maker_skew_respects_grid_and_keeps_exposure_separate_from_cash() {
        let (profile, mut lane) = defaults(PaperMmStrategy::DualMm);
        let positions = [Position {
            market: 1,
            up_micros: 10_000_000,
            down_micros: 0,
            cost_micros: 5_900_000,
        }];
        let portfolio = Portfolio {
            positions: &positions,
            reservations: &[],
            realized_micros: -199_000_000,
        };
        let action = paper_mm_signal(lane, profile, portfolio, PaperRole::Maker)
            .unwrap()
            .unwrap();
        assert_eq!((action.price_pips, action.size_micros), (5800, 5_000_000));
        lane.elapsed_ms = 300_000;
        assert_eq!(
            paper_mm_signal(lane, profile, portfolio, PaperRole::Maker).unwrap(),
            None
        );
    }

    #[test]
    fn wvm_taker_requires_net_edge_and_runs_once_per_side() {
        let (profile, mut lane) = defaults(PaperMmStrategy::Wvm);
        let positions = [Position {
            market: 1,
            up_micros: 0,
            down_micros: 0,
            cost_micros: 0,
        }];
        let portfolio = Portfolio {
            positions: &positions,
            reservations: &[],
            realized_micros: 0,
        };
        lane.context.fair_value_ppt = Some(700_000_000_000);
        lane.book.ask_pips = Some(6600);
        let action = paper_mm_signal(lane, profile, portfolio, PaperRole::Taker)
            .unwrap()
            .unwrap();
        assert_eq!((action.price_pips, action.size_micros), (6600, 5_000_000));
        lane.taker_taken = true;
        assert_eq!(
            paper_mm_signal(lane, profile, portfolio, PaperRole::Taker).unwrap(),
            None
        );
        lane.taker_taken = false;
        lane.book.ask_pips = Some(6800);
        assert_eq!(
            paper_mm_signal(lane, profile, portfolio, PaperRole::Taker).unwrap(),
            None
        );
    }
}
