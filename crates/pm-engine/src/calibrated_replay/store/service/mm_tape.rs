//! Frozen two-market replay. The quote planner, calibrated delivery and PMJ
//! account are the service's normal code. Time and books come from the tape.
use super::{add, orders, signals, Event, Input, MakerCohort, Market, Owner, Point};
use super::{Profile, Quote, Request, Series, Settings, Snapshot};
use crate::{require, Error, Result};
use pm_feeds::ManagerBook;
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
}

fn apply(owner: &mut Owner, events: Vec<Event>, cohort: &MakerCohort) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    owner.apply(
        Request {
            sequence: add(owner.sequence, 1)?,
            events,
        },
        Some(cohort),
    )
}

fn deliveries(
    owner: &Owner,
    snapshots: &[(Snapshot, Option<i64>)],
    at: u64,
    guarded: bool,
) -> Vec<Event> {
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
                    .and_then(|book| book.ask_pips.zip(book.ask_size_micros))
            } else {
                None
            };
            (at >= order.simulator.due_ms() || order.simulator.can_join_bid(at, quote.into()))
                .then_some(Event::Execution {
                    point: Point {
                        id: *id,
                        at_ms: at,
                        input: Input::Poll {
                            quote,
                            executable_top,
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
    settings.configure(owner.state.profile)?;
    require(
        owner.sequence == 0 && matches!(owner.state.profile, Profile::DualMm | Profile::Wvm),
        "paper MM replay requires a fresh Dual MM or WVM journal",
    )?;
    let batch = crate::strategy_cli::read::<Frame>(tape)?;
    let cohort = MakerCohort::load(&settings.maker_samples)?;
    let mut clock = 0;
    let mut cache = signals::Cache::default();
    for frame in batch.cases {
        require(
            frame.at_ms > clock && !frame.id.is_empty() && frame.id.len() <= 64,
            "paper MM replay frame clock or identity",
        )?;
        clock = frame.at_ms;
        let start = clock
            .checked_div(300_000)
            .unwrap_or_default()
            .saturating_mul(300);
        let mut previous = None;
        for observation in &frame.markets {
            require(
                observation.market.start_s == start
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
        let pending = deliveries(&owner, &snapshots, clock, settings.wvm_guard.is_some());
        apply(&mut owner, pending, &cohort)?;
        if frame.poll_only
            || !settings.admits_window(start)
            || (settings.wvm_guard.is_none()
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
                    &cohort,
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
                || *model,
            )?;
            let events = orders(
                &owner,
                snap,
                &plan,
                fee,
                clock,
                settings.wvm_guard.is_some(),
            )?;
            apply(&mut owner, events, &cohort)?;
        }
    }
    owner.view()
}
