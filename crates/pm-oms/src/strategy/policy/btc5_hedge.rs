//! A share-limited BTC5 hedge quote. Order ownership and portfolio admission are external.
use super::{Error, OpeningMarket, Outcome, Result};
use crate::strategy::{add, div, mul, sub};

const MICROS: i128 = 1_000_000;
const PICOS: i128 = MICROS * MICROS;
const PIP_PICOS: i128 = PICOS / 10_000;
const PAIR_EDGE_PICOS: i128 = PICOS / 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HedgeAsk {
    pub price_pips: u32,
    pub shares_micros: i64,
}

#[derive(Clone, Copy)]
pub struct HedgeDepth<'a> {
    pub outcome: Outcome,
    pub received_at_ms: u64,
    pub event_at_ms: u64,
    pub asks: &'a [HedgeAsk],
}

#[derive(Clone, Copy)]
pub struct HedgeParams {
    pub tick_pips: u32,
    pub minimum_micros: i64,
    /// Verified rate of the exponent-one, taker-only fee schedule.
    pub fee_rate_ppm: u32,
    pub window_loss_cap_micros: i64,
    pub defensive_loss_cap_micros: Option<i64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HedgeQuote {
    pub outcome: Outcome,
    pub limit_pips: u32,
    pub shares_micros: i64,
    pub cost_cap_micros: i64,
    pub full_fill_floor_picos: i64,
    pub defensive: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HedgeBlock {
    WorkingOrders,
    OutsideWindow,
    StaleDepth,
    BelowMinimumShares,
    PriceBand,
    BelowMinimumNotional,
    OffTick,
    UnfavorableEconomics,
    InsufficientDepth,
}

impl HedgeBlock {
    pub const fn label(self) -> &'static str {
        match self {
            Self::WorkingOrders => "working_orders",
            Self::OutsideWindow => "outside_window",
            Self::StaleDepth => "stale_depth",
            Self::BelowMinimumShares => "below_minimum_shares",
            Self::PriceBand => "price_band",
            Self::BelowMinimumNotional => "below_minimum_notional",
            Self::OffTick => "off_tick",
            Self::UnfavorableEconomics => "unfavorable_economics",
            Self::InsufficientDepth => "insufficient_depth",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HedgeAssessment {
    Quote(HedgeQuote),
    Blocked(HedgeBlock),
}

impl HedgeAssessment {
    pub const fn quote(self) -> Option<HedgeQuote> {
        match self {
            Self::Quote(quote) => Some(quote),
            Self::Blocked(_) => None,
        }
    }
}

/// Quote against confirmed holdings and fresh depth after earlier orders are terminal.
/// The caller must still verify market rules, journal risk and depth before sending.
pub fn btc5_share_hedge(
    position: OpeningMarket,
    depth: HedgeDepth<'_>,
    now_ms: u64,
    has_working_orders: bool,
    params: HedgeParams,
) -> Result<Option<HedgeQuote>> {
    Ok(assess_btc5_share_hedge(position, depth, now_ms, has_working_orders, params)?.quote())
}

/// Evaluate the same quote policy while retaining its deterministic hold reason.
pub fn assess_btc5_share_hedge(
    position: OpeningMarket,
    depth: HedgeDepth<'_>,
    now_ms: u64,
    has_working_orders: bool,
    params: HedgeParams,
) -> Result<HedgeAssessment> {
    if !(1..10_000).contains(&params.tick_pips)
        || !(1..=1_000_000).contains(&params.fee_rate_ppm)
        || params.minimum_micros <= 0
        || params.window_loss_cap_micros <= 0
        || params
            .defensive_loss_cap_micros
            .is_some_and(|cap| cap <= 0 || cap > params.window_loss_cap_micros)
        || position.window_start == 0
        || position.up_micros < 0
        || position.down_micros < 0
        || position.spent_picos < 0
    {
        return Err(Error::Range);
    }
    let start = position
        .window_start
        .checked_mul(1000)
        .ok_or(Error::Overflow)?;
    use HedgeAssessment::Blocked;
    if has_working_orders {
        return Ok(Blocked(HedgeBlock::WorkingOrders));
    }
    if now_ms < start || now_ms.saturating_sub(start) >= 300_000 {
        return Ok(Blocked(HedgeBlock::OutsideWindow));
    }
    if depth.received_at_ms > now_ms
        || now_ms.saturating_sub(depth.received_at_ms) > 2000
        || depth.event_at_ms.saturating_sub(now_ms) > 100
        || now_ms.saturating_sub(depth.event_at_ms) > 2000
    {
        return Ok(Blocked(HedgeBlock::StaleDepth));
    }
    let (own, other) = match depth.outcome {
        Outcome::Up => (position.up_micros, position.down_micros),
        Outcome::Down => (position.down_micros, position.up_micros),
    };
    let gap = sub(i128::from(other), i128::from(own))?;
    let shares = i64::try_from(mul(div(gap, 10_000)?, 10_000)?).map_err(|_| Error::Overflow)?;
    if shares < params.minimum_micros {
        return Ok(Blocked(HedgeBlock::BelowMinimumShares));
    }
    let mut remaining = shares;
    let mut principal_picos = 0;
    let mut previous = 0;
    for ask in depth.asks {
        if ask.price_pips <= previous || ask.shares_micros <= 0 {
            return Err(Error::Range);
        }
        if !(501..9500).contains(&ask.price_pips) {
            return Ok(Blocked(HedgeBlock::PriceBand));
        }
        previous = ask.price_pips;
        let filled = remaining.min(ask.shares_micros);
        let price_picos = mul(i128::from(ask.price_pips), PIP_PICOS)?;
        principal_picos = add(
            principal_picos,
            div(mul(i128::from(filled), price_picos)?, MICROS)?,
        )?;
        remaining = remaining.checked_sub(filled).ok_or(Error::Overflow)?;
        if remaining > 0 {
            continue;
        }
        if principal_picos < PICOS {
            return Ok(Blocked(HedgeBlock::BelowMinimumNotional));
        }
        if ask.price_pips.checked_rem(params.tick_pips) != Some(0) {
            return Ok(Blocked(HedgeBlock::OffTick));
        }
        let fee_picos = div(
            mul(price_picos.max(PICOS / 2), i128::from(params.fee_rate_ppm))?,
            MICROS,
        )?;
        let shares_wide = i128::from(shares);
        let bound_fee_micros = div(add(mul(shares_wide, fee_picos)?, PICOS - 1)?, PICOS)?;
        let cost_micros = add(
            div(mul(shares_wide, price_picos)?, PICOS)?,
            bound_fee_micros,
        )?;
        let before = sub(
            mul(i128::from(own), MICROS)?,
            i128::from(position.spent_picos),
        )?;
        let after = add(before, mul(sub(shares_wide, cost_micros)?, MICROS)?)?;
        let profitable =
            after >= mul(add(i128::from(own), shares_wide)?, PAIR_EDGE_PICOS / MICROS)?;
        let defense_floor = params
            .defensive_loss_cap_micros
            .map(|cap| mul(i128::from(cap), -MICROS))
            .transpose()?;
        let defensive = !profitable
            && before < 0
            && after > before
            && add(price_picos, fee_picos)? < PICOS
            && defense_floor.is_some_and(|floor| after >= floor);
        if !profitable && !defensive {
            return Ok(Blocked(HedgeBlock::UnfavorableEconomics));
        }
        return Ok(HedgeAssessment::Quote(HedgeQuote {
            outcome: depth.outcome,
            limit_pips: ask.price_pips,
            shares_micros: shares,
            cost_cap_micros: i64::try_from(cost_micros).map_err(|_| Error::Overflow)?,
            full_fill_floor_picos: i64::try_from(after).map_err(|_| Error::Overflow)?,
            defensive,
        }));
    }
    Ok(Blocked(HedgeBlock::InsufficientDepth))
}

#[cfg(test)]
#[allow(clippy::disallowed_macros, reason = "Unit test assertions")]
mod tests {
    use super::*;

    #[test]
    fn separates_fee_inclusive_defense_from_the_profitable_hedge() {
        let position = OpeningMarket {
            window_start: 300,
            up_micros: 10_009_000,
            down_micros: 0,
            spent_picos: 6_900_000_000_000,
        };
        let depth = HedgeDepth {
            outcome: Outcome::Down,
            received_at_ms: 300_000,
            event_at_ms: 300_000,
            asks: &[
                HedgeAsk {
                    price_pips: 3900,
                    shares_micros: 6_000_000,
                },
                HedgeAsk {
                    price_pips: 4000,
                    shares_micros: 4_000_000,
                },
            ],
        };
        let params = HedgeParams {
            tick_pips: 100,
            minimum_micros: 5_000_000,
            fee_rate_ppm: 50_000,
            window_loss_cap_micros: 7_500_000,
            defensive_loss_cap_micros: Some(1_150_000),
        };
        assert_eq!(
            btc5_share_hedge(position, depth, 300_100, false, params),
            Ok(Some(HedgeQuote {
                outcome: Outcome::Down,
                limit_pips: 4000,
                shares_micros: 10_000_000,
                cost_cap_micros: 4_250_000,
                full_fill_floor_picos: -1_150_000_000_000,
                defensive: true,
            }))
        );
        for cap in [None, Some(1_149_999)] {
            let params = HedgeParams {
                defensive_loss_cap_micros: cap,
                ..params
            };
            assert_eq!(
                btc5_share_hedge(position, depth, 300_100, false, params),
                Ok(None)
            );
            assert_eq!(
                assess_btc5_share_hedge(position, depth, 300_100, false, params),
                Ok(HedgeAssessment::Blocked(HedgeBlock::UnfavorableEconomics))
            );
        }
        assert_eq!(
            btc5_share_hedge(position, depth, 300_100, true, params),
            Ok(None)
        );
        assert_eq!(
            btc5_share_hedge(position, depth, 302_001, false, params),
            Ok(None)
        );
        for (depth, now, working, reason) in [
            (depth, 300_100, true, HedgeBlock::WorkingOrders),
            (depth, 302_001, false, HedgeBlock::StaleDepth),
            (
                HedgeDepth {
                    asks: &depth.asks[..1],
                    ..depth
                },
                300_100,
                false,
                HedgeBlock::InsufficientDepth,
            ),
            (
                HedgeDepth {
                    asks: &[HedgeAsk {
                        price_pips: 900,
                        shares_micros: 10_000_000,
                    }],
                    ..depth
                },
                300_100,
                false,
                HedgeBlock::BelowMinimumNotional,
            ),
        ] {
            assert_eq!(
                assess_btc5_share_hedge(position, depth, now, working, params),
                Ok(HedgeAssessment::Blocked(reason))
            );
        }
        let cheaper = HedgeDepth {
            asks: &[HedgeAsk {
                price_pips: 2700,
                shares_micros: 10_000_000,
            }],
            ..depth
        };
        assert_eq!(
            btc5_share_hedge(position, cheaper, 300_100, false, params),
            Ok(Some(HedgeQuote {
                outcome: Outcome::Down,
                limit_pips: 2700,
                shares_micros: 10_000_000,
                cost_cap_micros: 2_950_000,
                full_fill_floor_picos: 150_000_000_000,
                defensive: false,
            }))
        );
    }
}
