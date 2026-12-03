//! Admit a flat BTC5 round against the outcome of each leg filling independently.
use super::{Error, OpeningPrices, Outcome, Result, SCALE};
use crate::strategy::{add, div, mul, sub, Limits};
use alloc::vec::Vec;

const CENT_SHARE_MICROS: i128 = 10_000;
const PICOS_PER_MICRO: i128 = SCALE / 1_000_000;
const SOURCE_CASH_TOLERANCE_PICOS: i128 = 1_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningMarket {
    pub window_start: u64,
    pub up_micros: i64,
    pub down_micros: i64,
    /// Unsettled fills can have fractional micro-USDC cost.
    pub spent_picos: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningReservation {
    /// Index in the unresolved market snapshot.
    pub market: usize,
    pub outcome: Outcome,
    pub quantity_micros: i64,
    /// Includes any fees still reserved by the order owner.
    pub cost_picos: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningLimits {
    pub portfolio: Limits,
    pub cumulative_loss_micros: i64,
    pub window_loss_micros: i64,
    pub desired_micros: i64,
    pub minimum_micros: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningSize {
    pub quantity_micros: i64,
    pub up_reserved_micros: i64,
    pub down_reserved_micros: i64,
}

#[derive(Default)]
struct Pending {
    up: i128,
    down: i128,
    cost: i128,
    loss_if_up_wins: i128,
    loss_if_down_wins: i128,
    has_orders: bool,
}

impl Pending {
    fn add(&mut self, reservation: OpeningReservation) -> Result<()> {
        let quantity = i128::from(reservation.quantity_micros);
        let cost = i128::from(reservation.cost_picos);
        let own_outcome_loss = sub(cost, picos(reservation.quantity_micros)?)?.max(0);
        match reservation.outcome {
            Outcome::Up => {
                self.up = add(self.up, quantity)?;
                self.loss_if_up_wins = add(self.loss_if_up_wins, own_outcome_loss)?;
                self.loss_if_down_wins = add(self.loss_if_down_wins, cost)?;
            }
            Outcome::Down => {
                self.down = add(self.down, quantity)?;
                self.loss_if_up_wins = add(self.loss_if_up_wins, cost)?;
                self.loss_if_down_wins = add(self.loss_if_down_wins, own_outcome_loss)?;
            }
        }
        self.cost = add(self.cost, cost)?;
        self.has_orders = true;
        Ok(())
    }
}

fn picos(micros: i64) -> Result<i128> {
    mul(i128::from(micros), PICOS_PER_MICRO)
}

fn absolute(value: i128) -> Result<i128> {
    value.checked_abs().ok_or(Error::Overflow)
}

/// Size both maker legs together. Pending submissions and cancellations remain
/// in the input until the execution owner has reconciled their terminal state.
pub fn size_btc5_opening(
    prices: OpeningPrices,
    markets: &[OpeningMarket],
    reservations: &[OpeningReservation],
    opening_market: usize,
    realized_micros: i64,
    limits: OpeningLimits,
) -> Result<Option<OpeningSize>> {
    if markets.len() > 128 || reservations.len() > 512 {
        return Err(Error::PortfolioBound);
    }
    let opening = markets
        .get(opening_market)
        .ok_or(Error::PortfolioIdentity)?;
    let cap = limits.portfolio;
    if [prices.up_pips, prices.down_pips]
        .into_iter()
        .any(|price| !(501..9500).contains(&price))
        || prices.up_pips.saturating_add(prices.down_pips) > 9_900
        || [
            cap.market_net_micros,
            cap.market_cost_micros,
            cap.total_net_micros,
            cap.total_cost_micros,
            limits.cumulative_loss_micros,
            limits.window_loss_micros,
            limits.desired_micros,
            limits.minimum_micros,
        ]
        .into_iter()
        .any(|value| value <= 0)
        || i128::from(limits.desired_micros).checked_rem(CENT_SHARE_MICROS) != Some(0)
    {
        return Err(Error::Range);
    }

    let mut pending: Vec<_> = markets.iter().map(|_| Pending::default()).collect();
    for order in reservations {
        if order.quantity_micros < 0 || order.cost_picos < 0 {
            return Err(Error::Range);
        }
        pending
            .get_mut(order.market)
            .ok_or(Error::PortfolioIdentity)?
            .add(*order)?;
    }
    let mut used_cash = 0;
    let mut other_net = 0;
    let mut other_loss = 0;
    for (index, (market, orders)) in markets.iter().zip(pending).enumerate() {
        let up = i128::from(market.up_micros);
        let down = i128::from(market.down_micros);
        let spent = i128::from(market.spent_picos);
        if market.window_start == 0 || up < 0 || down < 0 || spent < 0 {
            return Err(Error::Range);
        }
        used_cash = add(used_cash, add(spent, orders.cost)?)?;
        if index == opening_market {
            if up != 0 || down != 0 || orders.has_orders {
                return Ok(None);
            }
            continue;
        }
        if market.window_start >= opening.window_start || orders.has_orders {
            let net = sub(up, down)?;
            let net_after_up = absolute(add(net, orders.up)?)?;
            let net_after_down = absolute(sub(net, orders.down)?)?;
            other_net = add(other_net, net_after_up.max(net_after_down))?;
        }
        let loss_if_up = sub(
            add(spent, orders.loss_if_up_wins)?,
            picos(market.up_micros)?,
        )?;
        let loss_if_down = sub(
            add(spent, orders.loss_if_down_wins)?,
            picos(market.down_micros)?,
        )?;
        other_loss = add(other_loss, loss_if_up.max(loss_if_down).max(0))?;
    }

    // At zero inventory, the worst independent fill is the dearer leg on its
    // own. Each extra hundredth of a share adds one price pip in USDC micros.
    let spent = i128::from(opening.spent_picos);
    let realized = picos(realized_micros)?;
    let pair_cost = add(
        picos(i64::from(prices.up_pips))?,
        picos(i64::from(prices.down_pips))?,
    )?;
    let one_side_cost = picos(i64::from(prices.up_pips.max(prices.down_pips)))?;
    let cash = sub(
        add(picos(cap.total_cost_micros)?, realized.min(0))?,
        used_cash,
    )?;
    let window_cash = sub(picos(cap.market_cost_micros)?, spent)?;
    let window_loss = sub(picos(limits.window_loss_micros)?, spent)?;
    let total_loss = sub(
        add(realized, picos(limits.cumulative_loss_micros)?)?,
        add(other_loss, spent)?,
    )?;
    let tolerance = SOURCE_CASH_TOLERANCE_PICOS;
    let total_net_room = sub(i128::from(cap.total_net_micros), other_net)?;
    let strict_loss_room = sub(sub(total_loss, tolerance)?, 1)?;
    let units = div(i128::from(limits.desired_micros), CENT_SHARE_MICROS)?
        .min(div(i128::from(cap.market_net_micros), CENT_SHARE_MICROS)?)
        .min(div(total_net_room, CENT_SHARE_MICROS)?)
        .min(div(add(cash, tolerance)?, pair_cost)?)
        .min(div(add(window_cash, tolerance)?, pair_cost)?)
        .min(div(add(window_loss, tolerance)?, one_side_cost)?)
        .min(div(strict_loss_room, one_side_cost)?);
    let quantity = mul(units, CENT_SHARE_MICROS)?;
    if quantity < i128::from(limits.minimum_micros) {
        return Ok(None);
    }
    let as_i64 = |value| i64::try_from(value).map_err(|_| Error::Overflow);
    Ok(Some(OpeningSize {
        quantity_micros: as_i64(quantity)?,
        up_reserved_micros: as_i64(mul(units, i128::from(prices.up_pips))?)?,
        down_reserved_micros: as_i64(mul(units, i128::from(prices.down_pips))?)?,
    }))
}

#[cfg(test)]
#[allow(clippy::disallowed_macros, reason = "Unit test assertions")]
mod tests {
    use super::*;

    const PRICES: OpeningPrices = OpeningPrices {
        up_pips: 4000,
        down_pips: 5900,
    };
    const CURRENT: OpeningMarket = OpeningMarket {
        window_start: 600,
        up_micros: 0,
        down_micros: 0,
        spent_picos: 0,
    };
    const LIMITS: OpeningLimits = OpeningLimits {
        portfolio: Limits {
            market_net_micros: 40_000_000,
            market_cost_micros: 100_000_000,
            total_net_micros: 40_000_000,
            total_cost_micros: 200_000_000,
        },
        cumulative_loss_micros: 100_000_000,
        window_loss_micros: 7_500_000,
        desired_micros: 30_000_000,
        minimum_micros: 5_000_000,
    };

    #[test]
    fn sizes_for_one_leg_filling_and_reserves_both_legs() {
        assert_eq!(
            size_btc5_opening(PRICES, &[CURRENT], &[], 0, 0, LIMITS),
            Ok(Some(OpeningSize {
                quantity_micros: 12_710_000,
                up_reserved_micros: 5_084_000,
                down_reserved_micros: 7_498_900,
            }))
        );
    }

    #[test]
    fn excludes_old_settlement_from_net_but_keeps_spend_and_pending_exposure() {
        let old = OpeningMarket {
            window_start: 300,
            up_micros: 40_000_000,
            down_micros: 0,
            spent_picos: 19_100_000_000_000,
        };
        let limits = OpeningLimits {
            portfolio: Limits {
                total_cost_micros: 28_100_000,
                market_cost_micros: 25_000_000,
                ..LIMITS.portfolio
            },
            cumulative_loss_micros: 25_000_000,
            ..LIMITS
        };
        let open = size_btc5_opening(PRICES, &[CURRENT, old], &[], 0, 0, limits);
        assert_eq!(
            open,
            Ok(Some(OpeningSize {
                quantity_micros: 9_090_000,
                up_reserved_micros: 3_636_000,
                down_reserved_micros: 5_363_100,
            }))
        );
        let pending = OpeningReservation {
            market: 1,
            outcome: Outcome::Down,
            quantity_micros: 1_000_000,
            cost_picos: 500_000_000_000,
        };
        assert_eq!(
            size_btc5_opening(PRICES, &[CURRENT, old], &[pending], 0, 0, limits),
            Ok(None)
        );
    }

    #[test]
    fn keeps_total_stop_strict_and_requires_the_market_minimum() {
        let prices = OpeningPrices {
            up_pips: 4000,
            down_pips: 5000,
        };
        let limits = OpeningLimits {
            cumulative_loss_micros: 7_500_000,
            ..LIMITS
        };
        assert_eq!(
            size_btc5_opening(prices, &[CURRENT], &[], 0, 0, limits),
            Ok(Some(OpeningSize {
                quantity_micros: 14_990_000,
                up_reserved_micros: 5_996_000,
                down_reserved_micros: 7_495_000,
            }))
        );
        let limits = OpeningLimits {
            minimum_micros: 15_000_000,
            ..limits
        };
        assert_eq!(
            size_btc5_opening(prices, &[CURRENT], &[], 0, 0, limits),
            Ok(None)
        );
    }
}
