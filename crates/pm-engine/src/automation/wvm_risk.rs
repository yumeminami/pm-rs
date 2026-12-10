//! A binary worst-case loss includes independently filled orders on the losing side.
use crate::{
    strategy_runtime::{cost, lifecycle::WvmBtc5},
    Error, Result,
};
use pm_oms::strategy::{self as s, Outcome, PaperRole, Portfolio};

struct WindowLoss {
    market: u64,
    up_wins: i64,
    down_wins: i64,
}
impl WindowLoss {
    fn worst(&self) -> i64 {
        self.up_wins.max(self.down_wins)
    }
}

fn losses(portfolio: Portfolio<'_>) -> Result<Vec<WindowLoss>> {
    let mut losses: Vec<_> = portfolio
        .positions
        .iter()
        .map(|p| WindowLoss {
            market: p.market,
            up_wins: p.cost_micros.saturating_sub(p.up_micros),
            down_wins: p.cost_micros.saturating_sub(p.down_micros),
        })
        .collect();
    for order in portfolio.reservations {
        let window = losses
            .iter_mut()
            .find(|l| l.market == order.market)
            .ok_or(Error::Invalid("WVM loss reservation market"))?;
        let losing_payout = match order.outcome {
            Outcome::Up => &mut window.down_wins,
            Outcome::Down => &mut window.up_wins,
        };
        *losing_payout =
            losing_payout.saturating_add(cost(order.remaining_micros, order.unit_cost_ppt)?);
    }
    Ok(losses)
}

pub(super) fn room(
    portfolio: Portfolio<'_>,
    guard: &WvmBtc5,
    market: u64,
    outcome: Outcome,
) -> Result<i64> {
    let (window, cumulative) = guard
        .window_loss_micros
        .zip(guard.cumulative_loss_micros)
        .ok_or(Error::Invalid("WVM pilot loss limits"))?;
    let losses = losses(portfolio)?;
    let current = losses
        .iter()
        .find(|l| l.market == market)
        .ok_or(Error::Invalid("WVM loss market"))?;
    let other_loss = losses
        .iter()
        .filter(|l| l.market != market)
        .fold(0_i64, |sum, l| sum.saturating_add(l.worst().max(0)));
    let portfolio_room = cumulative
        .saturating_add(portfolio.realized_micros)
        .saturating_sub(other_loss);
    // Unrealized profits cannot fund risk in another window.
    if portfolio_room < 0 {
        return Ok(0);
    }
    let cap = window.min(portfolio_room);
    if current.worst() > cap {
        return Ok(0);
    }
    let lost = match outcome {
        Outcome::Up => current.down_wins,
        Outcome::Down => current.up_wins,
    };
    Ok(cap.saturating_sub(lost))
}

pub(super) fn tripped(portfolio: Portfolio<'_>, guard: &WvmBtc5) -> Result<bool> {
    let (window, cumulative) = guard
        .window_loss_micros
        .zip(guard.cumulative_loss_micros)
        .ok_or(Error::Invalid("WVM pilot loss limits"))?;
    let losses = losses(portfolio)?;
    let budget = cumulative.saturating_add(portfolio.realized_micros);
    let loss = losses
        .iter()
        .fold(0_i64, |sum, l| sum.saturating_add(l.worst().max(0)));
    Ok(budget <= 0 || loss > budget || losses.iter().any(|l| l.worst() > window))
}

pub(super) fn unit(price: u32, role: PaperRole, fee_ppm: u32) -> Result<i64> {
    let spend = i64::from(price).saturating_mul(100_000_000);
    if role == PaperRole::Maker {
        return Ok(spend);
    }
    // Even if the fill price improves, its fee is bounded by the fee at the
    // lesser of the limit and 50¢. The journal holds this fee separately.
    let fee_price = price.min(5000);
    let unit = s::paper_mm_unit_cost(fee_price, role, fee_ppm)
        .map_err(|_| Error::Invalid("WVM taker fee"))?;
    Ok(spend.saturating_add(unit.saturating_sub(i64::from(fee_price).saturating_mul(100_000_000))))
}

pub(super) fn affordable(budget: i64, unit_cost: i64) -> Result<i64> {
    let shares = i128::from(budget)
        .saturating_mul(1_000_000_000_000)
        .checked_div(i128::from(unit_cost))
        .ok_or(Error::Invalid("WVM affordable size"))?;
    Ok(i64::try_from(shares).unwrap_or(i64::MAX))
}

#[test]
fn simultaneous_orders_do_not_assume_the_opposite_leg_fills() {
    let guard = WvmBtc5 {
        window_count: 8,
        total_cost_micros: 50_000_000,
        window_loss_micros: Some(7_500_000),
        cumulative_loss_micros: Some(10_000_000),
    };
    let positions = [
        s::Position {
            market: 1,
            cost_micros: 3_000_000,
            up_micros: 6_000_000,
            down_micros: 0,
        },
        s::Position {
            market: 2,
            cost_micros: 2_000_000,
            up_micros: 4_000_000,
            down_micros: 0,
        },
    ];
    let reservations = [
        s::Reservation {
            id: 1,
            market: 1,
            outcome: Outcome::Up,
            remaining_micros: 2_000_000,
            unit_cost_ppt: 500_000_000_000,
            cancel_ready_ms: None,
        },
        s::Reservation {
            id: 2,
            market: 1,
            outcome: Outcome::Down,
            remaining_micros: 2_000_000,
            unit_cost_ppt: 500_000_000_000,
            cancel_ready_ms: None,
        },
    ];
    let portfolio = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: -3_000_000,
    };
    assert_eq!(
        room(portfolio, &guard, 1, Outcome::Up).ok(),
        Some(1_000_000)
    );
    assert_eq!(
        room(portfolio, &guard, 1, Outcome::Down).ok(),
        Some(7_000_000)
    );
    assert_eq!(tripped(portfolio, &guard).ok(), Some(false));
    let breached = Portfolio {
        realized_micros: -5_000_000,
        ..portfolio
    };
    assert_eq!(tripped(breached, &guard).ok(), Some(true));
    assert_eq!(room(breached, &guard, 1, Outcome::Down).ok(), Some(0));
}
