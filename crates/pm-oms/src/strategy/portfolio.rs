//! Source portfolio room, with exact reservation products and explicit evaluation time.
//! A snapshot is evidence supplied by the caller, not ownership of ledger reservations.
use super::{add, div, mul, sub, Error, Result, SCALE};
use alloc::collections::BTreeSet;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Up,
    Down,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub market: u64,
    pub up_micros: i64,
    pub down_micros: i64,
    /// Unresolved purchase cost including fees; settled PnL is separate.
    pub cost_micros: i64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reservation {
    pub id: u64,
    pub market: u64,
    pub outcome: Outcome,
    pub remaining_micros: i64,
    pub unit_cost_ppt: i64,
    /// Source paper-model cancellation deadline. A live adapter must retain
    /// `None` until cancellation evidence permits release; elapsed time is not proof.
    pub cancel_ready_ms: Option<u64>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub market_net_micros: i64,
    pub market_cost_micros: i64,
    pub total_net_micros: i64,
    pub total_cost_micros: i64,
}
#[derive(Clone, Copy, Debug)]
pub struct Portfolio<'a> {
    /// Includes every unresolved market, including orphans and the current market.
    pub positions: &'a [Position],
    pub reservations: &'a [Reservation],
    pub realized_micros: i64,
}
impl Portfolio<'_> {
    pub(super) fn check(&self, limits: Limits) -> Result<()> {
        if self.positions.len() > 128 || self.reservations.len() > 512 {
            return Err(Error::PortfolioBound);
        }
        if limits.market_net_micros <= 0
            || limits.market_cost_micros <= 0
            || limits.total_net_micros <= 0
            || limits.total_cost_micros <= 0
        {
            return Err(Error::Range);
        }
        let mut markets = BTreeSet::new();
        for p in self.positions {
            if p.market == 0 || !markets.insert(p.market) {
                return Err(Error::PortfolioIdentity);
            }
            if p.up_micros < 0 || p.down_micros < 0 || p.cost_micros < 0 {
                return Err(Error::Range);
            }
        }
        let mut ids = BTreeSet::new();
        for r in self.reservations {
            if r.id == 0 || !ids.insert(r.id) || !markets.contains(&r.market) {
                return Err(Error::PortfolioIdentity);
            }
            if r.remaining_micros <= 0 || !(1..=SCALE).contains(&i128::from(r.unit_cost_ppt)) {
                return Err(Error::Range);
            }
        }
        Ok(())
    }
    pub(super) fn position(&self, market: u64) -> Result<&Position> {
        self.positions
            .iter()
            .find(|p| p.market == market)
            .ok_or(Error::PortfolioIdentity)
    }
    pub(super) fn active(&self, id: u64, market: u64, outcome: Outcome) -> Result<&Reservation> {
        self.reservations
            .iter()
            .find(|r| {
                r.id == id
                    && r.market == market
                    && r.outcome == outcome
                    && r.cancel_ready_ms.is_none()
            })
            .ok_or(Error::PortfolioIdentity)
    }
}

/// Limit a buy by the worse binary payout, allowing opposing resting orders to
/// fill independently. A confirmed profit may not be put back at risk.
pub fn payout_room(
    portfolio: Portfolio<'_>,
    market: u64,
    outcome: Outcome,
    now_ms: u64,
    unit_cost_ppt: i64,
    max_loss_micros: i64,
    take_profit_micros: i64,
) -> Result<i64> {
    let unit = i128::from(unit_cost_ppt);
    if !(1..=SCALE).contains(&unit) || max_loss_micros <= 0 || take_profit_micros <= 0 {
        return Err(Error::Range);
    }
    // Both thresholds must be disabled to skip settlement payout checks.
    if max_loss_micros == i64::MAX && take_profit_micros == i64::MAX {
        return Ok(i64::MAX);
    }
    let pos = portfolio.position(market)?;
    let up = sub(i128::from(pos.up_micros), pos.cost_micros.into())?;
    let down = sub(i128::from(pos.down_micros), pos.cost_micros.into())?;
    let confirmed = up.min(down);
    if confirmed >= i128::from(take_profit_micros) {
        return Ok(0);
    }
    let mut up = mul(up, SCALE)?;
    let mut down = mul(down, SCALE)?;
    for r in portfolio
        .reservations
        .iter()
        .filter(|r| r.market == market && r.cancel_ready_ms.is_none_or(|at| now_ms < at))
    {
        let cost = mul(r.remaining_micros.into(), r.unit_cost_ppt.into())?;
        match r.outcome {
            Outcome::Up => down = sub(down, cost)?,
            Outcome::Down => up = sub(up, cost)?,
        }
    }
    let limit = if confirmed > 0 {
        0
    } else {
        i128::from(max_loss_micros).saturating_neg()
    };
    // A pre-existing breach may still reduce risk. The candidate fill cannot
    // worsen the current worst case, even if it is the only order that fills.
    let minimum = mul(limit, SCALE)?.min(up).min(down);
    let other = if outcome == Outcome::Up { down } else { up };
    Ok(i64::try_from(div(sub(other, minimum)?, unit)?).unwrap_or(i64::MAX))
}

/// Floor the source's five simultaneous constraints to executable share micros.
/// `exclude` is for a consumed pending taker or a maker being considered for keep.
/// It does not authorize releasing an exchange/ledger reservation.
#[allow(clippy::too_many_arguments, reason = "Explicit pure decision inputs")]
pub fn room(
    portfolio: Portfolio<'_>,
    market: u64,
    outcome: Outcome,
    now_ms: u64,
    unit_cost_ppt: i64,
    desired_micros: i64,
    limits: Limits,
    exclude: Option<u64>,
) -> Result<i64> {
    portfolio.check(limits)?;
    if !(1..=SCALE).contains(&i128::from(unit_cost_ppt)) || desired_micros < 0 {
        return Err(Error::Range);
    }
    if let Some(id) = exclude {
        portfolio.active(id, market, outcome)?;
    }
    let local = portfolio.position(market)?;
    let net = sub(i128::from(local.up_micros), i128::from(local.down_micros))?;
    let directional = if outcome == Outcome::Up {
        net
    } else {
        sub(0, net)?
    };
    let mut total_cost = 0;
    let mut total_net = 0;
    for p in portfolio.positions {
        total_cost = add(total_cost, mul(i128::from(p.cost_micros), SCALE)?)?;
        let n = sub(i128::from(p.up_micros), i128::from(p.down_micros))?;
        total_net = add(total_net, n.checked_abs().ok_or(Error::Overflow)?)?;
    }
    let mut local_reserved = 0;
    let mut same_side = 0;
    for r in portfolio.reservations {
        if Some(r.id) == exclude || r.cancel_ready_ms.is_some_and(|at| at <= now_ms) {
            continue;
        }
        let qty = i128::from(r.remaining_micros);
        let cost = mul(qty, i128::from(r.unit_cost_ppt))?;
        total_cost = add(total_cost, cost)?;
        total_net = add(total_net, qty)?;
        if r.market == market {
            local_reserved = add(local_reserved, cost)?;
            if r.outcome == outcome {
                same_side = add(same_side, qty)?;
            }
        }
    }
    let total_limit = i128::from(limits.total_cost_micros);
    let cash_limit = total_limit.min(add(total_limit, i128::from(portfolio.realized_micros))?);
    let local_cash = sub(
        mul(
            sub(
                i128::from(limits.market_cost_micros),
                i128::from(local.cost_micros),
            )?,
            SCALE,
        )?,
        local_reserved,
    )?;
    let total_cash = sub(mul(cash_limit, SCALE)?, total_cost)?;
    let directional_room = sub(
        sub(i128::from(limits.market_net_micros), directional)?,
        same_side,
    )?;
    let reducing = sub(sub(0, directional)?, same_side)?.max(0);
    let net_room = add(
        sub(i128::from(limits.total_net_micros), total_net)?.max(0),
        reducing,
    )?;
    let available = i128::from(desired_micros)
        .min(directional_room)
        .min(div(local_cash, i128::from(unit_cost_ppt))?)
        .min(div(total_cash, i128::from(unit_cost_ppt))?)
        .min(net_room)
        .max(0);
    i64::try_from(available).map_err(|_| Error::Overflow)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[allow(clippy::disallowed_macros, reason = "Unit test assertions")]
mod tests {
    use super::*;

    #[test]
    fn counts_partial_or_full_pending_fills_against_the_worse_payout() {
        let position = Position {
            market: 1,
            up_micros: 34_000_000,
            down_micros: 34_000_000,
            cost_micros: 32_810_000,
        };
        let pending = [Reservation {
            id: 1,
            market: 1,
            outcome: Outcome::Up,
            remaining_micros: 1_000_000,
            unit_cost_ppt: 500_000_000_000,
            cancel_ready_ms: None,
        }];
        let portfolio = Portfolio {
            positions: &[position],
            reservations: &pending,
            realized_micros: 0,
        };
        let qty = |side, take_profit| {
            payout_room(
                portfolio,
                1,
                side,
                0,
                670_000_000_000,
                17_400_000,
                take_profit,
            )
            .unwrap()
        };
        assert_eq!(qty(Outcome::Down, 15_000_000), 1_776_119);
        assert_eq!(qty(Outcome::Up, 15_000_000), 1_029_850);
        assert_eq!(qty(Outcome::Down, 1_000_000), 0);
    }

    #[test]
    fn skips_locked_profit_restrictions_only_when_both_thresholds_are_disabled() {
        let position = Position {
            market: 1,
            up_micros: 34_000_000,
            down_micros: 34_000_000,
            cost_micros: 32_810_000,
        };
        let portfolio = Portfolio {
            positions: &[position],
            reservations: &[],
            realized_micros: 0,
        };
        let qty = |max_loss, take_profit| {
            payout_room(
                portfolio,
                1,
                Outcome::Up,
                0,
                500_000_000_000,
                max_loss,
                take_profit,
            )
            .unwrap()
        };
        assert_eq!(qty(i64::MAX, i64::MAX), i64::MAX);
        assert_eq!(qty(i64::MAX, 1_000_000), 0);
        assert_eq!(qty(17_400_000, i64::MAX), 2_380_000);
    }

    #[test]
    fn allows_risk_reducing_orders_when_confirmed_loss_is_already_above_limit() {
        let positions = [Position {
            market: 1,
            up_micros: 30_000_000,
            down_micros: 0,
            cost_micros: 24_000_000,
        }];
        let portfolio = Portfolio {
            positions: &positions,
            reservations: &[],
            realized_micros: 0,
        };
        let qty = |side| {
            payout_room(
                portfolio,
                1,
                side,
                0,
                500_000_000_000,
                17_400_000,
                15_000_000,
            )
            .unwrap()
        };
        assert_eq!(qty(Outcome::Up), 0);
        assert_eq!(qty(Outcome::Down), 60_000_000);
    }
}
