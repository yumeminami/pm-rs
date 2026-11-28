//! Visible-bid maker proposal; preserve existing queue by ID only after both room checks.
use super::{Book, Cancel, Context, Reason, LATENCY_MS};
use crate::strategy::{add, div, mul, room, sub, Error, Limits, Outcome, Portfolio, Result, SCALE};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MakerParams {
    pub delta_ppt: i64,
    pub min_edge_ppt: i64,
    pub base_qty_micros: i64,
    pub limits: Limits,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MakerQuote {
    pub price_pips: u32,
    pub qty_micros: i64,
    pub queue_micros: i64,
    pub ready_ms: u64,
    pub expires_ms: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MakerDecision {
    pub reason: Reason,
    pub cancel: Option<Cancel>,
    pub keep: Option<u64>,
    pub place: Option<MakerQuote>,
}
fn round_mill(value: i128) -> Result<i128> {
    let step = SCALE / 1000;
    let q = value.checked_div_euclid(step).ok_or(Error::Overflow)?;
    let rem = value.checked_rem_euclid(step).ok_or(Error::Overflow)?;
    let rounded = if rem > step / 2 || (rem == step / 2 && q % 2 != 0) {
        add(q, 1)?
    } else {
        q
    };
    mul(rounded, 10)
}
pub fn maker(
    context: Context,
    portfolio: Portfolio<'_>,
    book: Book,
    params: MakerParams,
    old_id: Option<u64>,
    expires_ms: u64,
) -> Result<MakerDecision> {
    portfolio.check(params.limits)?;
    book.check()?;
    if params.base_qty_micros <= 0
        || expires_ms < context.now_ms
        || !(0..=SCALE).contains(&i128::from(params.delta_ppt))
        || !(0..=SCALE).contains(&i128::from(params.min_edge_ppt))
    {
        return Err(Error::Range);
    }
    let local = portfolio.position(context.market)?;
    let old = old_id
        .map(|id| portfolio.active(id, context.market, context.outcome))
        .transpose()?;
    if old.is_some_and(|r| r.unit_cost_ppt % 100_000_000 != 0) {
        return Err(Error::Range);
    }
    let mut decision = MakerDecision {
        reason: Reason::InvalidFv,
        cancel: context.cancel(old_id)?,
        keep: None,
        place: None,
    };
    let Some(fv) = context.fair_value()? else {
        return Ok(decision);
    };
    let (Some(bid), Some(ask)) = (book.bid_pips, book.ask_pips) else {
        decision.reason = Reason::MissingBook;
        return Ok(decision);
    };
    let net = sub(i128::from(local.up_micros), i128::from(local.down_micros))?;
    let skew = div(
        mul(net, SCALE / 100)?,
        i128::from(params.limits.market_net_micros),
    )?
    .clamp(-SCALE / 100, SCALE / 100);
    let raw = add(
        sub(fv, i128::from(params.delta_ppt))?,
        if context.outcome == Outcome::Up {
            sub(0, skew)?
        } else {
            skew
        },
    )?;
    let rounded = round_mill(
        raw.min(sub(mul(i128::from(ask), 100_000_000)?, SCALE / 100)?)
            .min(mul(i128::from(bid), 100_000_000)?),
    )?;
    if rounded < 100
        || rounded != i128::from(bid)
        || sub(fv, mul(rounded, 100_000_000)?)? < i128::from(params.min_edge_ppt)
    {
        decision.reason = Reason::PriceOrEdge;
        return Ok(decision);
    }
    let Some(queue) = book.bid_size_micros.filter(|_| book.fresh(context.now_ms)) else {
        decision.reason = Reason::StaleDepth;
        return Ok(decision);
    };
    let unit = i64::try_from(mul(rounded, 100_000_000)?).map_err(|_| Error::Overflow)?;
    let size = |exclude| {
        room(
            portfolio,
            context.market,
            context.outcome,
            context.now_ms,
            unit,
            params.base_qty_micros,
            params.limits,
            exclude,
        )
    };
    let qty = size(None)?;
    if qty == 0 {
        decision.reason = Reason::RiskLimit;
        return Ok(decision);
    }
    if let Some(old) = old.filter(|old| old.unit_cost_ppt == unit) {
        if old.remaining_micros <= size(Some(old.id))? {
            decision.cancel = None;
            decision.keep = Some(old.id);
            decision.reason = Reason::Quoted;
        } else {
            decision.reason = Reason::CancelPending;
        }
    } else {
        decision.place = Some(MakerQuote {
            price_pips: bid,
            qty_micros: qty,
            queue_micros: queue,
            ready_ms: context
                .now_ms
                .checked_add(LATENCY_MS)
                .ok_or(Error::Overflow)?,
            expires_ms,
        });
        decision.reason = Reason::Quoted;
    }
    Ok(decision)
}
