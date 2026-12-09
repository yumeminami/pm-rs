//! Frozen two-market replay. The quote planner, calibrated delivery and PMJ
//! account are the service's normal code. Time and books come from the tape.
use super::super::{
    execution_evidence::{EvidenceInput, OrderInput},
    Payout,
};
use super::{add, orders, signals, Event, Input, MakerCohort, Market, Owner, Point};
use super::{Profile, Quote, Request, Series, Settings, Snapshot};
use crate::calibrated_replay::{Direction, Role};
use crate::{require, Error, Result};
use pm_feeds::ManagerBook;
use pm_oms::strategy::PaperRole;
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    market: Market,
    up: Option<ManagerBook>,
    down: Option<ManagerBook>,
    tick: u32,
    minimum: i64,
    supports_twap60: bool,
    model_ppt: Option<i64>,
}

impl Observation {
    fn split(self) -> (Snapshot, Option<i64>) {
        let model = self.model_ppt;
        let snapshot = Snapshot {
            market: self.market,
            up: self.up,
            down: self.down,
            tick: self.tick,
            minimum: self.minimum,
            fee: None,
            supports_twap60: self.supports_twap60,
        };
        (snapshot, model)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    id: String,
    at_ms: u64,
    markets: Vec<Observation>,
    #[serde(default)]
    poll_only: bool,
    #[serde(default)]
    evidence: Vec<ObservationEvent>,
    #[serde(default)]
    settlements: Vec<Settlement>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservationEvent {
    at_ms: u64,
    input: EvidenceInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settlement {
    condition_id: String,
    payout: Payout,
}

fn apply(owner: &mut Owner, events: Vec<Event>, cohort: Option<&MakerCohort>) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    owner.apply(
        Request {
            sequence: add(owner.sequence, 1)?,
            events,
        },
        cohort,
    )
}

fn deliveries(
    owner: &Owner,
    snapshots: &[(Snapshot, Option<i64>)],
    at: u64,
    settings: &Settings,
) -> Vec<Event> {
    let guarded = settings.settlement_guard.is_some();
    owner
        .state
        .account
        .orders()
        .iter()
        .filter(|(_, order)| !order.terminal())
        .filter_map(|(id, order)| {
            let instrument = order.core().risk().intent().instrument();
            let (condition, outcome) = owner.state.instruments.get(&instrument)?;
            let lane = match outcome {
                super::super::Outcome::Up => super::SignalOutcome::Up,
                super::super::Outcome::Down => super::SignalOutcome::Down,
            };
            let book = snapshots
                .iter()
                .find(|(snap, _)| &snap.market.condition_id == condition)
                .and_then(|(snap, _)| snap.quote(lane))
                .filter(|book| !guarded || book.fresh(at));
            let quote: Quote = book.into();
            let executable_top = if guarded && order.simulator.uses_depth() {
                book.filter(|book| super::fresh_depth(book, at))
                    .filter(|book| {
                        book.depth_at_ms.is_some_and(|depth| {
                            settings.taker_depth_at_arrival(depth, order.submitted_ms, at)
                        })
                    })
                    .and_then(|book| book.ask_pips.zip(book.ask_size_micros))
            } else {
                None
            };
            let executable_depth_at_ms = book
                .filter(|_| settings.taker_arrival_ms.is_some() && executable_top.is_some())
                .and_then(|book| book.depth_at_ms);
            (at >= order.simulator.due_ms() || order.simulator.can_join_bid(at, quote.into()))
                .then_some(Event::Execution {
                    point: Point {
                        id: *id,
                        at_ms: at,
                        input: Input::Poll {
                            quote,
                            executable_top,
                            executable_depth_at_ms,
                            delivery_rejected: false,
                        },
                    },
                    book_prices: None,
                })
        })
        .collect()
}

pub(in super::super) fn replay_mm(
    mut owner: Owner,
    mut settings: Settings,
    tape: &Path,
) -> Result<String> {
    super::configure_strategy(&owner, &mut settings)?;
    require(
        owner.sequence == 0 && matches!(owner.state.profile, Profile::DualMm | Profile::Wvm),
        "paper MM replay requires a fresh Dual MM or WVM journal",
    )?;
    let batch = crate::strategy_cli::read::<Frame>(tape)?;
    let cohort = settings
        .evidence_execution
        .is_none()
        .then(|| MakerCohort::load(&settings.maker_samples))
        .transpose()?;
    let cohort = cohort.as_ref();
    let mut clock = 0;
    let mut cache = signals::Cache::default();
    for frame in batch.cases {
        require(
            frame.at_ms > clock && !frame.id.is_empty() && frame.id.len() <= 64,
            "paper MM replay frame clock or identity",
        )?;
        let previous_clock = clock;
        clock = frame.at_ms;
        let start = clock
            .checked_div(300_000)
            .unwrap_or_default()
            .saturating_mul(300);
        let mut previous = None;
        for observation in &frame.markets {
            require(
                (!settings.frozen_btc5_strategy || observation.market.series == Series::Btc5)
                    && observation.market.start_s == start
                    && previous != Some(Series::Eth5)
                    && previous != Some(observation.market.series),
                "paper MM replay uses unique BTC5 then ETH5 observations",
            )?;
            previous = Some(observation.market.series);
        }
        let snapshots = frame
            .markets
            .into_iter()
            .map(Observation::split)
            .collect::<Vec<_>>();
        if settings.evidence_execution.is_some() {
            let mut last = previous_clock;
            for event in &frame.evidence {
                require(
                    event.at_ms > previous_clock && event.at_ms >= last && event.at_ms <= clock,
                    "paper market evidence outside receive interval",
                )?;
                last = event.at_ms;
            }
            let market_at = frame.evidence.first().map_or(clock, |event| event.at_ms);
            for (snap, _) in &snapshots {
                if let Some(window) = owner.state.windows.get(&snap.market.condition_id) {
                    require(
                        window.market == snap.market,
                        "paper MM replay changed market identity",
                    )?;
                } else {
                    apply(
                        &mut owner,
                        vec![Event::Market {
                            at_ms: market_at,
                            market: snap.market.clone(),
                        }],
                        cohort,
                    )?;
                }
            }
            for event in frame.evidence {
                apply(
                    &mut owner,
                    vec![Event::MarketEvidence {
                        at_ms: event.at_ms,
                        input: event.input,
                    }],
                    cohort,
                )?;
            }
            apply(
                &mut owner,
                vec![Event::MarketEvidence {
                    at_ms: clock,
                    input: EvidenceInput::Clock,
                }],
                cohort,
            )?;
            for row in frame.settlements {
                apply(
                    &mut owner,
                    vec![Event::Settlement {
                        at_ms: clock,
                        condition_id: row.condition_id,
                        payout: row.payout,
                    }],
                    cohort,
                )?;
            }
        } else {
            require(
                frame.evidence.is_empty() && frame.settlements.is_empty(),
                "paper replay evidence requires evidence_execution settings",
            )?;
            let pending = deliveries(&owner, &snapshots, clock, &settings);
            apply(&mut owner, pending, cohort)?;
        }
        if frame.poll_only
            || !settings.admits_window(start)
            || (settings.settlement_guard.is_none()
                && owner
                    .state
                    .account
                    .orders()
                    .values()
                    .any(|order| !order.terminal()))
        {
            continue;
        }
        for &series in settings.series(owner.state.profile) {
            let Some((snap, model)) = snapshots
                .iter()
                .find(|(snap, _)| snap.market.series == series)
            else {
                cache.clear_quotes(series);
                continue;
            };
            if let Some(window) = owner.state.windows.get(&snap.market.condition_id) {
                require(
                    window.market == snap.market,
                    "paper MM replay changed market identity",
                )?;
            } else {
                let market = snap.market.clone();
                apply(
                    &mut owner,
                    vec![Event::Market {
                        at_ms: clock,
                        market,
                    }],
                    cohort,
                )?;
            }
            let window = owner
                .state
                .windows
                .get(&snap.market.condition_id)
                .ok_or(Error::Invalid("paper MM replay market"))?;
            let fee = match series {
                Series::Btc5 => settings.btc_fee_rate_ppm,
                Series::Eth5 => settings.eth_fee_rate_ppm,
            };
            let plan = signals::mm_actions(
                &owner.state,
                snap,
                window,
                clock,
                fee,
                &settings,
                &mut cache,
                None,
                || {
                    model
                        .map(|probability_ppt| signals::FairValue {
                            probability_ppt,
                            reference_prices: None,
                        })
                        .ok_or("reference_history_not_ready")
                },
            )?;
            let events = if let Some(timing) = settings.evidence_execution {
                let mut id = owner.state.last_order_id;
                plan.iter()
                    .map(|action| {
                        id = add(id, 1)?;
                        Ok(Event::EvidenceOrder {
                            at_ms: clock,
                            order: OrderInput {
                                id,
                                token: snap.asset(action.outcome).into(),
                                side: Direction::Buy,
                                role: if action.role == PaperRole::Maker {
                                    Role::Maker
                                } else {
                                    Role::Taker
                                },
                                price_pips: action.price_pips,
                                size_micros: action.size_micros,
                                fee_rate_ppm: fee,
                                timing,
                                full_taker: false,
                            },
                            book_prices: snap.prices(),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?
            } else {
                orders(&owner, snap, &plan, fee, clock, &settings)?
            };
            apply(&mut owner, events, cohort)?;
        }
    }
    owner.view()
}
