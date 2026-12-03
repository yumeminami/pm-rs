//! Post-only maker decisions preserve queue identity during transient input gaps.
//! The caller supplies the timestamped valuation and clears it on source fences.
//! Fresh depth gates placements. Risk failures cancel instead of extending grace.
//! Crossing intent joins the visible bid without converting it to a taker.
//! The historical oracle calls the same risk checks with its original pricing rules.
use super::{Book, Cancel, Context, Reason, LATENCY_MS};
use crate::strategy::{add, div, mul, room, sub, Error, Limits, Outcome, Portfolio, Result, SCALE};

/// Maximum age of the last successful valuation used by the maker overlay.
pub const QUOTE_GRACE_MS: u64 = 5_000;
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
    maker_with_policy(context, portfolio, book, params, old_id, expires_ms, false)
}

/// Historical comparison entry point for the offline Python oracle.
pub fn maker_source(
    context: Context,
    portfolio: Portfolio<'_>,
    book: Book,
    params: MakerParams,
    old_id: Option<u64>,
    expires_ms: u64,
) -> Result<MakerDecision> {
    maker_with_policy(context, portfolio, book, params, old_id, expires_ms, true)
}

fn maker_with_policy(
    context: Context,
    portfolio: Portfolio<'_>,
    book: Book,
    params: MakerParams,
    old_id: Option<u64>,
    expires_ms: u64,
    source_parity: bool,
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
    if !source_parity && context.now_ms.saturating_sub(context.fair_value_at_ms) > QUOTE_GRACE_MS {
        return Ok(decision);
    }
    let usable = book
        .bid_pips
        .zip(book.ask_pips)
        .zip(book.bid_size_micros)
        .filter(|_| book.fresh(context.now_ms));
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
    let intended = if source_parity {
        let Some((bid, ask)) = book.bid_pips.zip(book.ask_pips) else {
            decision.reason = Reason::MissingBook;
            return Ok(decision);
        };
        let source_cap = sub(mul(i128::from(ask), 100_000_000)?, SCALE / 100)?;
        let price = round_mill(raw.min(source_cap).min(mul(i128::from(bid), 100_000_000)?))?;
        if price != i128::from(bid) {
            decision.reason = Reason::PriceOrEdge;
            return Ok(decision);
        }
        price
    } else {
        round_mill(raw)?
    };
    let eligible = |price: i128| -> Result<bool> {
        Ok((100..10_000).contains(&price)
            && price <= intended
            && sub(fv, mul(price, 100_000_000)?)? >= i128::from(params.min_edge_ppt))
    };
    let size = |unit, exclude| {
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
    decision.reason = match usable {
        None if book.bid_pips.is_none() || book.ask_pips.is_none() => Reason::MissingBook,
        None => Reason::StaleDepth,
        Some(_) => Reason::PriceOrEdge,
    };
    if source_parity && !eligible(intended)? {
        decision.reason = Reason::PriceOrEdge;
        return Ok(decision);
    }
    if let Some(old) = old {
        let price = i128::from(old.unit_cost_ppt / 100_000_000);
        let keep_price = if source_parity {
            price == intended && usable.is_some()
        } else {
            eligible(price)? && usable.is_none_or(|((_, ask), _)| price < i128::from(ask))
        };
        if keep_price {
            if size(old.unit_cost_ppt, None)? == 0 {
                decision.reason = Reason::RiskLimit;
                return Ok(decision);
            }
            if old.remaining_micros > size(old.unit_cost_ppt, Some(old.id))? {
                decision.reason = if source_parity {
                    Reason::CancelPending
                } else {
                    Reason::RiskLimit
                };
                return Ok(decision);
            }
            decision.cancel = None;
            decision.keep = Some(old.id);
            if usable.is_some() {
                decision.reason = Reason::Quoted;
            }
            return Ok(decision);
        }
    }
    if let Some(((bid, _), queue)) = usable {
        if !eligible(i128::from(bid))? {
            return Ok(decision);
        }
        let unit = i64::from(bid)
            .checked_mul(100_000_000)
            .ok_or(Error::Overflow)?;
        let qty = size(unit, None)?;
        if qty == 0 {
            decision.reason = Reason::RiskLimit;
            return Ok(decision);
        }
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
