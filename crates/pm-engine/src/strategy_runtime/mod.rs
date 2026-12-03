//! One ordered policy loop for paper and authenticated account adapters.
//! Every lane observes prior operations; proposals never manufacture fills or sends.
//! Ownership, persistence and V3 execution semantics: docs/STRATEGY_DISPATCH.md.
pub mod budget;
#[cfg(any(feature = "paired-stream", feature = "auto-strategy"))]
pub mod clock;
pub mod config;
#[cfg(any(feature = "paired-stream", feature = "auto-strategy"))]
pub mod cycle_source;
#[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
pub mod lifecycle;
#[cfg(any(feature = "paired-stream", feature = "auto-strategy"))]
pub mod lifecycle_worker;
pub mod parameters;
pub mod source_binding;
#[cfg(any(feature = "paired-stream", feature = "auto-strategy"))]
pub mod stream_credentials;
mod types;
mod valuation;
use crate::{require, Error, Result};
use config::{Leg, Market, Params};
use pm_oms::strategy as s;
pub use types::{Decisions, Kind, Op, Spec, Step, Valuation};
pub use valuation::{valuation, QuoteValues};

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("paired clock/id overflow"))
}
fn policy<T>(r: s::Result<T>) -> Result<T> {
    r.map_err(|_| Error::Invalid("paired policy contract"))
}
pub fn fee_unit(rate: i64, pips: u32) -> Result<i64> {
    require((1..10000).contains(&pips), "paired fee price")?;
    let value = i128::from(rate)
        .checked_mul(i128::from(pips))
        .and_then(|v| v.checked_mul(10_000i128.checked_sub(i128::from(pips))?))
        .ok_or(Error::Invalid("paired fee overflow"))?;
    i64::try_from(value / 100_000_000).map_err(|_| Error::Invalid("paired fee range"))
}
pub fn cost(qty: i64, unit: i64) -> Result<i64> {
    let n = i128::from(qty)
        .checked_mul(i128::from(unit))
        .and_then(|v| v.checked_add(999_999_999_999))
        .ok_or(Error::Invalid("paired cost overflow"))?;
    i64::try_from(n / 1_000_000_000_000).map_err(|_| Error::Invalid("paired cost range"))
}

pub struct Lane {
    pub market: Market,
    pub now: u64,
    pub params: Params,
    pub positions: Vec<s::Position>,
    pub reservations: Vec<s::Reservation>,
    pub book: s::Book,
    pub quote_value: Option<(u64, i64)>,
    pub old_maker: Option<u64>,
    pub pending: Option<s::PendingTake>,
    pub taken: bool,
    pub next_id: u64,
    pub tick_pips: u32,
    pub order_count: usize,
    pub cash_budget: i64,
    pub taker_enabled: bool,
    pub budget_taker: Option<budget::Limits>,
    pub send_window: [bool; 2],
}
pub trait Runtime {
    fn valuations(&mut self) -> Result<Vec<Valuation>>;
    fn lane(&self, market: u64, leg: Leg) -> Result<Option<Lane>>;
    fn apply(&mut self, market: u64, leg: Leg, operation: &Op) -> Result<()>;
    // Offline audit only. Observe the exact pre-operation lane; never recompute
    // it after a preceding cancellation, reservation or fill has changed it.
    fn observe_maker(&mut self, _: &Lane, _: s::Context, _: s::MakerDecision) -> Result<()> {
        Ok(())
    }
    fn observe_taker(&mut self, _: &Lane, _: s::Context, _: s::TakerDecision) -> Result<()> {
        Ok(())
    }
}
fn push(runtime: &mut impl Runtime, step: &mut Step, op: Op) -> Result<()> {
    runtime.apply(step.market, step.leg, &op)?;
    step.operations.push(op);
    Ok(())
}
fn propose_budget(
    runtime: &mut impl Runtime,
    step: &mut Step,
    mut spec: Spec,
    resize: bool,
    lane: &Lane,
    limits: budget::Limits,
) -> Result<()> {
    let quantity = (spec
        .qty_micros
        .min(limits.affordable(lane.cash_budget, spec.price_pips)?)
        / 10_000)
        .checked_mul(10_000)
        .ok_or(Error::Invalid("automatic budget grid"))?;
    if quantity < lane.market.min_qty_micros || (!resize && quantity != spec.qty_micros) {
        step.reason.push_str(":budget_funding_or_size");
        return Ok(());
    }
    let Some(plan) = limits.plan(
        quantity,
        spec.price_pips,
        lane.tick_pips,
        lane.market.min_qty_micros,
    )?
    else {
        step.reason.push_str(":budget_cash_grid_or_minimum");
        return Ok(());
    };
    if spec.kind == Kind::Fok
        && lane
            .book
            .ask_pips
            .zip(lane.book.ask_size_micros)
            .is_none_or(|(ask, depth)| {
                i128::from(depth)
                    .checked_mul(i128::from(ask))
                    .and_then(|n| n.checked_div(10_000))
                    .is_none_or(|cash| cash < i128::from(plan.budget.cash().micros()))
            })
    {
        step.reason.push_str(":budget_cash_depth");
        return Ok(());
    }
    require(plan.hold <= lane.cash_budget, "automatic budget rounding")?;
    if quantity != spec.qty_micros {
        step.reason.push_str(":budget_size_adapted");
    }
    spec.qty_micros = quantity;
    push(runtime, step, Op::Place { spec })
}
fn propose(
    runtime: &mut impl Runtime,
    step: &mut Step,
    mut spec: Spec,
    resize: bool,
) -> Result<()> {
    let lane = runtime
        .lane(spec.market, spec.leg)?
        .ok_or(Error::Invalid("inactive strategy lane"))?;
    if !lane
        .send_window
        .get(usize::from(spec.kind != Kind::Maker))
        .copied()
        .unwrap_or(false)
    {
        step.reason.push_str(":market_window");
        return Ok(());
    }
    if lane.order_count >= 512
        || !spec.price_pips.is_multiple_of(lane.tick_pips)
        || spec.ready_ms >= spec.expires_ms
    {
        step.reason.push_str(":execution_boundary");
        return Ok(());
    }
    if let Some(limits) = lane.budget_taker.filter(|_| spec.kind != Kind::Maker) {
        return propose_budget(runtime, step, spec, resize, &lane, limits);
    }
    let unit = i64::from(spec.price_pips)
        .checked_mul(100_000_000)
        .and_then(|p| {
            p.checked_add(if spec.kind == Kind::Maker {
                0
            } else {
                fee_unit(lane.params.fee_rate_ppt, spec.price_pips).ok()?
            })
        })
        .ok_or(Error::Invalid("paired unit overflow"))?;
    let free = lane.cash_budget.saturating_sub(8192).max(0);
    let affordable = i64::try_from(
        (i128::from(free)
            .checked_mul(1_000_000_000_000)
            .and_then(|v| v.checked_div(i128::from(unit)))
            .ok_or(Error::Invalid("paired budget overflow"))?)
        .min(i128::from(i64::MAX)),
    )
    .map_err(|_| Error::Invalid("paired budget range"))?;
    let quantity = (spec.qty_micros.min(affordable) / 10_000)
        .checked_mul(10_000)
        .ok_or(Error::Invalid("paired quantity grid"))?;
    if quantity < lane.market.min_qty_micros || (!resize && quantity != spec.qty_micros) {
        step.reason.push_str(":funding_or_size");
        return Ok(());
    }
    if quantity != spec.qty_micros {
        step.reason.push_str(":size_adapted");
    }
    spec.qty_micros = quantity;
    require(cost(quantity, unit)? <= free, "paired budget rounding")?;
    push(runtime, step, Op::Place { spec })
}
pub fn decide(runtime: &mut impl Runtime) -> Result<Decisions> {
    let valuations = runtime.valuations()?;
    let mut steps = Vec::new();
    for v in &valuations {
        for (taker, leg) in [
            (false, Leg::Up),
            (false, Leg::Down),
            (true, Leg::Up),
            (true, Leg::Down),
        ] {
            let Some(mut lane) = runtime.lane(v.market, leg)? else {
                continue;
            };
            let context = s::Context {
                market: v.market,
                outcome: leg.outcome(),
                now_ms: lane.now,
                fair_value_ppt: v.fair_value_ppt,
                fair_value_at_ms: lane.now,
            };
            let portfolio = s::Portfolio {
                positions: &lane.positions,
                reservations: &lane.reservations,
                realized_micros: 0,
            };
            let mut step = Step {
                market: v.market,
                leg,
                taker,
                reason: String::new(),
                operations: Vec::new(),
            };
            if taker && !lane.taker_enabled {
                step.reason = "budget_fok_requires_explicit_risk_profile".into();
                steps.push(step);
                continue;
            }
            // A clock tick is not new executable depth. Retain the unsigned
            // budget reservation until the post-latency snapshot arrives.
            if taker
                && lane.budget_taker.is_some()
                && !lane.taken
                && v.fair_value_ppt.is_some()
                && lane.pending.is_some_and(|pending| {
                    lane.now >= pending.ready_ms
                        && lane.book.depth_at_ms.is_none_or(|at| at < pending.ready_ms)
                })
            {
                step.reason = "budget_waiting_for_depth".into();
                steps.push(step);
                continue;
            }
            let expires_ms = lane
                .market
                .quote_end_s
                .checked_mul(1000)
                .ok_or(Error::Invalid("paired expiration"))?;
            if !taker {
                let retry_depth = v.retry_depth();
                let context = match lane.quote_value {
                    Some((at, fv)) if retry_depth || v.retry_spot() => s::Context {
                        fair_value_ppt: Some(fv),
                        fair_value_at_ms: at,
                        ..context
                    },
                    _ => context,
                };
                if retry_depth {
                    lane.book.depth_at_ms = None;
                }
                let d = policy(s::maker(
                    context,
                    portfolio,
                    lane.book,
                    lane.params.maker(),
                    lane.old_maker,
                    expires_ms,
                ))?;
                runtime.observe_maker(&lane, context, d)?;
                step.reason = format!("{:?}", d.reason);
                if let Some(c) = d.cancel {
                    push(
                        runtime,
                        &mut step,
                        Op::Cancel {
                            id: c.id,
                            ready_ms: c.ready_ms,
                        },
                    )?;
                }
                if let Some(id) = d.keep {
                    push(runtime, &mut step, Op::Keep { id })?;
                }
                if let Some(q) = d.place {
                    let next = runtime
                        .lane(v.market, leg)?
                        .ok_or(Error::Invalid("inactive strategy lane"))?
                        .next_id;
                    propose(
                        runtime,
                        &mut step,
                        Spec {
                            id: next,
                            market: v.market,
                            leg,
                            kind: Kind::Maker,
                            price_pips: q.price_pips,
                            qty_micros: q.qty_micros,
                            ready_ms: q.ready_ms,
                            expires_ms: q.expires_ms,
                        },
                        true,
                    )?;
                }
            } else {
                // The maker pass owns unavailable-FV cancellation. The
                // taker still consumes pending reservations as before.
                if v.fair_value_ppt.is_none() {
                    lane.old_maker = None;
                }
                let d = policy(s::taker(
                    context,
                    portfolio,
                    lane.book,
                    lane.params.taker(),
                    lane.old_maker,
                    lane.pending,
                    lane.taken,
                ))?;
                runtime.observe_taker(&lane, context, d)?;
                step.reason = format!("{:?}", d.reason);
                if let Some(c) = d.cancel {
                    push(
                        runtime,
                        &mut step,
                        Op::Cancel {
                            id: c.id,
                            ready_ms: c.ready_ms,
                        },
                    )?;
                }
                if let Some(id) = d.consume_pending {
                    push(runtime, &mut step, Op::Consume { id })?;
                }
                if let Some(p) = d.proposal {
                    let (kind, price_pips, qty_micros, ready_ms) = match p {
                        s::TakeProposal::Pending {
                            limit_pips,
                            qty_micros,
                            ready_ms,
                            ..
                        } => (Kind::WaitingTake, limit_pips, qty_micros, ready_ms),
                        s::TakeProposal::Fok {
                            limit_pips,
                            qty_micros,
                            ..
                        } => (Kind::Fok, limit_pips, qty_micros, lane.now),
                    };
                    let next = runtime
                        .lane(v.market, leg)?
                        .ok_or(Error::Invalid("inactive strategy lane"))?
                        .next_id;
                    propose(
                        runtime,
                        &mut step,
                        Spec {
                            id: next,
                            market: v.market,
                            leg,
                            kind,
                            price_pips,
                            qty_micros,
                            ready_ms,
                            expires_ms,
                        },
                        kind != Kind::Fok,
                    )?;
                }
            }
            steps.push(step);
        }
    }
    Ok(Decisions { valuations, steps })
}
