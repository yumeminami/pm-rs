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
