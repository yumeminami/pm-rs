//! WVM latency/edge/FOK eligibility; execution and ledger ownership remain external.
use super::{Book, Cancel, Context, Reason, LATENCY_MS};
use crate::strategy::{add, div, mul, room, sub, Error, Limits, Portfolio, Result, SCALE};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TakerParams {
    /// Historical source fee rate, explicitly supplied; not a venue fee assertion.
    pub fee_rate_ppt: i64,
    pub min_edge_ppt: i64,
    pub base_qty_micros: i64,
    pub limits: Limits,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingTake {
    pub reservation_id: u64,
    pub limit_pips: u32,
    pub ready_ms: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TakeProposal {
    Pending {
        limit_pips: u32,
        qty_micros: i64,
        unit_cost_ppt: i64,
        ready_ms: u64,
    },
    /// Eligibility only. Route through OMS/risk/execution; never credit a fill here.
    Fok {
        limit_pips: u32,
        ask_pips: u32,
        qty_micros: i64,
        unit_cost_ppt: i64,
    },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TakerDecision {
    pub reason: Reason,
    pub cancel: Option<Cancel>,
    pub consume_pending: Option<u64>,
    pub proposal: Option<TakeProposal>,
}
pub fn taker(
    context: Context,
    portfolio: Portfolio<'_>,
    book: Book,
    params: TakerParams,
    old_maker: Option<u64>,
    pending: Option<PendingTake>,
    already_taken: bool,
) -> Result<TakerDecision> {
    portfolio.check(params.limits)?;
    portfolio.position(context.market)?;
    book.check()?;
    if params.base_qty_micros <= 0
        || !(0..=SCALE).contains(&i128::from(params.fee_rate_ppt))
        || !(0..=SCALE).contains(&i128::from(params.min_edge_ppt))
    {
        return Err(Error::Range);
    }
    if let Some(id) = old_maker {
        portfolio.active(id, context.market, context.outcome)?;
    }
    let held = pending
        .map(|p| portfolio.active(p.reservation_id, context.market, context.outcome))
        .transpose()?;
    if let Some(p) = pending {
        let limit_unit = mul(i128::from(p.limit_pips), 100_000_000)?;
        if !(1..10000).contains(&p.limit_pips)
            || Some(p.reservation_id) == old_maker
            || held.is_some_and(|r| i128::from(r.unit_cost_ppt) < limit_unit)
        {
            return Err(Error::Range);
        }
    }
    let mut decision = TakerDecision {
        reason: Reason::InvalidFv,
        cancel: None,
        consume_pending: None,
        proposal: None,
    };
    let Some(fv) = context.fair_value()? else {
        decision.cancel = context.cancel(old_maker)?;
        decision.consume_pending = pending.map(|p| p.reservation_id);
        return Ok(decision);
    };
    if already_taken {
        decision.reason = Reason::AlreadyTaken;
        return Ok(decision);
    }
    if pending.is_some_and(|p| context.now_ms < p.ready_ms) {
        decision.reason = Reason::LatencyWait;
        return Ok(decision);
    }
    decision.consume_pending = pending.map(|p| p.reservation_id);
    let Some(ask) = book.ask_pips else {
        decision.reason = Reason::MissingAsk;
        return Ok(decision);
    };
    let fee = div(
        mul(
            mul(i128::from(params.fee_rate_ppt), i128::from(ask))?,
            sub(10_000, i128::from(ask))?,
        )?,
        100_000_000,
    )?;
    let unit = i64::try_from(add(mul(i128::from(ask), 100_000_000)?, fee)?)
        .map_err(|_| Error::Overflow)?;
    if sub(fv, i128::from(unit))? < i128::from(params.min_edge_ppt) {
        decision.reason = Reason::InsufficientEdge;
        return Ok(decision);
    }
    decision.cancel = context.cancel(old_maker)?;
    let capacity = |desired| {
        room(
            portfolio,
            context.market,
            context.outcome,
            context.now_ms,
            unit,
            desired,
            params.limits,
            decision.consume_pending,
        )
    };
    let qty = capacity(params.base_qty_micros)?;
    if qty == 0 {
        decision.reason = Reason::RiskLimit;
        return Ok(decision);
    }
    if let (Some(p), Some(held)) = (pending, held) {
        let size = held.remaining_micros;
        if ask > p.limit_pips
            || !book.fresh(context.now_ms)
            || book.depth_at_ms.is_none_or(|at| at < p.ready_ms)
            || book.ask_size_micros.is_none_or(|depth| depth < size)
            || capacity(size)? < size
        {
            decision.reason = Reason::FokFailed;
            return Ok(decision);
        }
        decision.reason = Reason::FokProposed;
        decision.proposal = Some(TakeProposal::Fok {
            limit_pips: p.limit_pips,
            ask_pips: ask,
            qty_micros: size,
            unit_cost_ppt: unit,
        });
    } else {
        decision.reason = Reason::SubmittedPending;
        decision.proposal = Some(TakeProposal::Pending {
            limit_pips: ask,
            qty_micros: qty,
            unit_cost_ppt: unit,
            ready_ms: context
                .now_ms
                .checked_add(LATENCY_MS)
                .ok_or(Error::Overflow)?,
        });
    }
    Ok(decision)
}
