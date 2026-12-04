//! Offline comparisons keep the historical source maker policy and shared risk checks.
//! Offline one-leg policy adapter. All positions and reservations are explicit input.
use crate::{require, strategy_cli, Result};
use pm_oms::strategy as s;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
#[derive(Clone, Copy, Deserialize)]
pub(super) enum Outcome {
    Up,
    Down,
}
impl From<Outcome> for s::Outcome {
    fn from(v: Outcome) -> Self {
        match v {
            Outcome::Up => Self::Up,
            Outcome::Down => Self::Down,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    market: u64,
    outcome: Outcome,
    now_ms: u64,
    fair_value_ppt: Option<i64>,
    fair_value_at_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    market: u64,
    up_micros: i64,
    down_micros: i64,
    cost_micros: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reservation {
    id: u64,
    market: u64,
    outcome: Outcome,
    remaining_micros: i64,
    unit_cost_ppt: i64,
    cancel_ready_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Portfolio {
    positions: Vec<Position>,
    reservations: Vec<Reservation>,
    realized_micros: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
    market_net_micros: i64,
    market_cost_micros: i64,
    total_net_micros: i64,
    total_cost_micros: i64,
}
impl From<Limits> for s::Limits {
    fn from(value: Limits) -> Self {
        Self {
            market_net_micros: value.market_net_micros,
            market_cost_micros: value.market_cost_micros,
            total_net_micros: value.total_net_micros,
            total_cost_micros: value.total_cost_micros,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    bid_pips: Option<u32>,
    ask_pips: Option<u32>,
    bid_size_micros: Option<i64>,
    ask_size_micros: Option<i64>,
    depth_at_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    reservation_id: u64,
    limit_pips: u32,
    ready_ms: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SignalProfile {
    DualMm,
    Wvm,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SignalRole {
    Maker,
    Taker,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Maker {
        delta_ppt: i64,
        min_edge_ppt: i64,
        base_qty_micros: i64,
        old_maker: Option<u64>,
        expires_ms: u64,
    },
    Taker {
        fee_rate_ppt: i64,
        min_edge_ppt: i64,
        base_qty_micros: i64,
        old_maker: Option<u64>,
        pending: Option<Pending>,
        already_taken: bool,
    },
    SignalPaper {
        strategy: SignalProfile,
        role: SignalRole,
        bbo_at_ms: u64,
        tick_pips: u32,
        minimum_micros: i64,
        fee_rate_ppm: u32,
        credits_micros: i64,
        elapsed_ms: u64,
        taker_taken: bool,
        delta_ppt: i64,
        min_maker_edge_ppt: i64,
        min_taker_edge_ppt: i64,
        base_qty_micros: i64,
        initial_cash_micros: i64,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    context: Context,
    portfolio: Portfolio,
    book: Book,
    limits: Limits,
    request: Request,
}
fn cancellation(c: Option<s::Cancel>) -> Value {
    c.map_or(Value::Null, |c| json!({"id":c.id,"ready_ms":c.ready_ms}))
}
pub(super) fn maker_decision(d: s::MakerDecision) -> Value {
    json!({"reason":format!("{:?}",d.reason),"cancel":cancellation(d.cancel),"keep":d.keep,
        "place":d.place.map(|q|json!({"price_pips":q.price_pips,"qty_micros":q.qty_micros,"queue_micros":q.queue_micros,"ready_ms":q.ready_ms,"expires_ms":q.expires_ms}))})
}
pub(super) fn taker_decision(d: s::TakerDecision) -> Value {
    let proposal = d.proposal.map(|p|match p {
        s::TakeProposal::Pending {limit_pips,qty_micros,unit_cost_ppt,ready_ms} => json!({"kind":"pending","limit_pips":limit_pips,"qty_micros":qty_micros,"unit_cost_ppt":unit_cost_ppt,"ready_ms":ready_ms}),
        s::TakeProposal::Fok {limit_pips,ask_pips,qty_micros,unit_cost_ppt} => json!({"kind":"fok_proposal","limit_pips":limit_pips,"ask_pips":ask_pips,"qty_micros":qty_micros,"unit_cost_ppt":unit_cost_ppt}),
    });
    json!({"reason":format!("{:?}",d.reason),"cancel":cancellation(d.cancel),"consume_pending":d.consume_pending,"proposal":proposal})
}
fn evaluate(c: Case) -> s::Result<Value> {
    let positions: Vec<_> = c
        .portfolio
        .positions
        .into_iter()
        .map(|p| s::Position {
            market: p.market,
            up_micros: p.up_micros,
            down_micros: p.down_micros,
            cost_micros: p.cost_micros,
        })
        .collect();
    let reservations: Vec<_> = c
        .portfolio
        .reservations
        .into_iter()
        .map(|r| s::Reservation {
            id: r.id,
            market: r.market,
            outcome: r.outcome.into(),
            remaining_micros: r.remaining_micros,
            unit_cost_ppt: r.unit_cost_ppt,
            cancel_ready_ms: r.cancel_ready_ms,
        })
        .collect();
    let portfolio = s::Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: c.portfolio.realized_micros,
    };
    let context = s::Context {
        market: c.context.market,
        outcome: c.context.outcome.into(),
        now_ms: c.context.now_ms,
        fair_value_ppt: c.context.fair_value_ppt,
        fair_value_at_ms: c.context.fair_value_at_ms,
    };
    let book = s::Book {
        bid_pips: c.book.bid_pips,
        ask_pips: c.book.ask_pips,
        bid_size_micros: c.book.bid_size_micros,
        ask_size_micros: c.book.ask_size_micros,
        depth_at_ms: c.book.depth_at_ms,
    };
    let limits = c.limits.into();
    match c.request {
        Request::Maker {
            delta_ppt,
            min_edge_ppt,
            base_qty_micros,
            old_maker,
            expires_ms,
        } => {
            let d = s::maker_source(
                context,
                portfolio,
                book,
                s::MakerParams {
                    delta_ppt,
                    min_edge_ppt,
                    base_qty_micros,
                    limits,
                },
                old_maker,
                expires_ms,
            )?;
            Ok(maker_decision(d))
        }
        Request::Taker {
            fee_rate_ppt,
            min_edge_ppt,
            base_qty_micros,
            old_maker,
            pending,
            already_taken,
        } => {
            let pending = pending.map(|p| s::PendingTake {
                reservation_id: p.reservation_id,
                limit_pips: p.limit_pips,
                ready_ms: p.ready_ms,
            });
            let d = s::taker(
                context,
                portfolio,
                book,
                s::TakerParams {
                    fee_rate_ppt,
                    min_edge_ppt,
                    base_qty_micros,
                    limits,
                },
                old_maker,
                pending,
                already_taken,
            )?;
            Ok(taker_decision(d))
        }
        Request::SignalPaper {
            strategy,
            role,
            bbo_at_ms,
            tick_pips,
            minimum_micros,
            fee_rate_ppm,
            credits_micros,
            elapsed_ms,
            taker_taken,
            delta_ppt,
            min_maker_edge_ppt,
            min_taker_edge_ppt,
            base_qty_micros,
            initial_cash_micros,
        } => {
            let kind = match strategy {
                SignalProfile::DualMm => s::PaperMmStrategy::DualMm,
                SignalProfile::Wvm => s::PaperMmStrategy::Wvm,
            };
            let role = match role {
                SignalRole::Maker => s::PaperRole::Maker,
                SignalRole::Taker => s::PaperRole::Taker,
            };
            let profile = s::PaperMmProfile {
                strategy: kind,
                delta_ppt,
                min_maker_edge_ppt,
                min_taker_edge_ppt,
                base_qty_micros,
                initial_cash_micros,
                limits,
            };
            let lane = s::PaperMmLane {
                context,
                book,
                bbo_at_ms,
                tick_pips,
                minimum_micros,
                fee_rate_ppm,
                credits_micros,
                elapsed_ms,
                taker_taken,
            };
            let action = s::paper_mm_signal(lane, profile, portfolio, role)?;
            Ok(json!(action.map(
                |a| json!({"price_pips":a.price_pips,"size_micros":a.size_micros,"reason":a.reason})
            )))
        }
    }
}
pub fn run(path: &Path, args: &[&str]) -> Result<String> {
    require(args.is_empty(), "strategy-decision INPUT.json")?;
    let batch: strategy_cli::Batch<Case> = strategy_cli::read(path)?;
    let mut results = Vec::new();
    for c in batch.cases {
        require(!c.id.is_empty() && c.id.len() <= 64, "strategy case id")?;
        let id = c.id.clone();
        results.push(match evaluate(c) {
            Ok(d) => json!({"id":id,"status":"ready","decision":d}),
            Err(e) => json!({"id":id,"status":"unavailable","reason":format!("{e:?}")}),
        });
    }
    Ok(serde_json::to_string(
        &json!({"version":1,"model":"r4-local-policy-v1","scope":"single-outcome-policy","strategy_runtime":false,"cases":results}),
    )?)
}
