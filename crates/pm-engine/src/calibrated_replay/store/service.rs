//! Read-only Manager and public feeds driving an isolated calibrated account.
mod journal_log;
mod mm_tape;
mod signals;
mod sources;
use super::{add, Event, Market, Owner, Profile, Request, Series, UTC_DAY_MS};
use crate::calibrated_replay::{
    fresh_taker_depth, Direction, Input, MakerCohort, Point, Quote, Role,
};
use crate::{require, Error, Result};
use pm_feeds::{ManagerBook, ManagerFeed, ManagerSeries};
use pm_oms::sim::CalibratedResult;
use pm_oms::strategy::{Outcome as SignalOutcome, PaperAction, PaperRole, WVM_START_MS};
use pm_types::{Price, Qty, Side};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) use mm_tape::replay_mm;

const MIN_DECISION_INTERVAL: Duration = Duration::from_millis(250);
const IDLE_DECISION_INTERVAL: Duration = Duration::from_secs(2);
const BTC5_WINDOW_SECS: u64 = 300;
const WVM_TRIAL_SECS: u64 = 12 * BTC5_WINDOW_SECS;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    feed_socket: PathBuf,
    maker_samples: PathBuf,
    evidence_execution: Option<super::execution_evidence::Timing>,
    stop_after_seconds: Option<u64>,
    projection_file: Option<PathBuf>,
    mm_override_file: Option<PathBuf>,
    #[serde(default)]
    start_at_window: u64,
    stop_at_window: Option<u64>,
    wvm_btc5_trial_start: Option<u64>,
    wvm_btc5_start_ms: Option<u64>,
    #[serde(default)]
    wvm_btc5_late_reduce_only: bool,
    btc_fee_rate_ppm: u32,
    eth_fee_rate_ppm: u32,
    #[serde(alias = "wvm_guard")]
    settlement_guard: Option<SettlementGuard>,
    taker_arrival_ms: Option<u64>,
    #[serde(default)]
    readable_journal: bool,
    risk: signals::Risk,
    rules: signals::Rules,
    #[serde(skip)]
    frozen_btc5_strategy: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettlementGuard {
    window_loss_micros: i64,
    take_profit_micros: i64,
}

impl Settings {
    fn configure(&mut self, profile: Profile) -> Result<()> {
        if let Some(start) = self.wvm_btc5_trial_start {
            require(
                matches!(profile, Profile::Wvm)
                    && start > 0
                    && self.start_at_window == 0
                    && self.stop_at_window.is_none()
                    && self.stop_after_seconds.is_none()
                    && self.mm_override_file.is_none(),
                "WVM BTC5 trial requires its own window schedule",
            )?;
            let end = add(start, WVM_TRIAL_SECS)?;
            require(end.checked_mul(1_000).is_some(), "WVM BTC5 trial clock")?;
            self.start_at_window = start;
            self.stop_at_window = Some(end);
        }
        require(
            self.start_at_window.is_multiple_of(BTC5_WINDOW_SECS)
                && self.stop_after_seconds != Some(0)
                && self.stop_at_window.is_none_or(|window| {
                    window.is_multiple_of(BTC5_WINDOW_SECS) && window > self.start_at_window
                })
                && self.btc_fee_rate_ppm <= 1_000_000
                && self.eth_fee_rate_ppm <= 1_000_000
                && (!self.wvm_btc5_late_reduce_only
                    || (matches!(profile, Profile::Wvm) && self.settlement_guard.is_some()))
                && self.wvm_btc5_start_ms.is_none_or(|start| {
                    matches!(profile, Profile::Wvm)
                        && self.settlement_guard.is_some()
                        && start < WVM_START_MS
                })
                && self.settlement_guard.is_none_or(|guard| {
                    matches!(profile, Profile::DualMm | Profile::Wvm)
                        && guard.window_loss_micros > 0
                        && guard.take_profit_micros > 0
                })
                && self.taker_arrival_ms.is_none_or(|delay| {
                    matches!(profile, Profile::Wvm)
                        && self.settlement_guard.is_some()
                        && self.evidence_execution.is_none()
                        && (1..=10_000).contains(&delay)
                }),
            "paper service settings",
        )?;
        if let Some(timing) = self.evidence_execution {
            require(
                matches!(profile, Profile::DualMm | Profile::Wvm),
                "paper evidence execution profile",
            )?;
            timing.check()?;
        }
        self.risk.check()?;
        self.rules.check(profile)
    }

    fn admits_window(&self, start: u64) -> bool {
        start >= self.start_at_window && self.stop_at_window.is_none_or(|end| start < end)
    }

    fn taker_depth_at_arrival(&self, depth_at: u64, submitted: u64, observed: u64) -> bool {
        self.taker_arrival_ms.is_none() || fresh_taker_depth(depth_at, submitted, observed)
    }

    fn series(&self, profile: Profile) -> &'static [Series] {
        if !self.frozen_btc5_strategy
            && self.wvm_btc5_trial_start.is_none()
            && matches!(profile, Profile::DualMm | Profile::Wvm)
        {
            &[Series::Btc5, Series::Eth5]
        } else {
            &[Series::Btc5]
        }
    }
}

fn trial_drained(owner: &Owner, settings: &Settings, now: u64) -> bool {
    settings.wvm_btc5_trial_start.is_some()
        && settings.stop_at_window.is_some_and(|end| now >= end)
        && owner
            .state
            .account
            .orders()
            .values()
            .all(|order| order.terminal())
        && owner.state.windows.values().all(|row| row.payout.is_some())
}

struct Snapshot {
    market: Market,
    up: Option<ManagerBook>,
    down: Option<ManagerBook>,
    tick: u32,
    minimum: i64,
    fee: Option<u32>,
    supports_twap60: bool,
}

fn now_ms() -> Result<u64> {
    Ok(pm_venue::wall_time_ns()?
        .checked_div(1_000_000)
        .unwrap_or_default())
}

fn fresh_depth(book: &ManagerBook, at: u64) -> bool {
    book.depth_at_ms
        .is_some_and(|stamp| stamp <= at && at.saturating_sub(stamp) <= 2_000)
}

impl Snapshot {
    fn capture(feed: &mut ManagerFeed, series: Series, window: u64) -> Result<Option<Self>> {
        let route = match series {
            Series::Btc5 => ManagerSeries::Btc5,
            Series::Eth5 => ManagerSeries::Eth5,
        };
        let Some(public) = feed.market(route, window)? else {
            return Ok(None);
        };
        let up = feed.book(&public.up_token)?;
        let down = feed.book(&public.down_token)?;
        Ok(Some(Self {
            market: Market {
                series,
                start_s: window,
                slug: public.slug,
                condition_id: public.condition_id,
                up_token: public.up_token,
                down_token: public.down_token,
                external: None,
            },
            up,
            down,
            tick: public.tick_pips,
            minimum: public.minimum_size_micros,
            fee: public.fee_rate_ppm,
            supports_twap60: public.supports_twap60,
        }))
    }

    fn prices(&self) -> Option<[u32; 4]> {
        let (up, down) = (self.up.as_ref()?, self.down.as_ref()?);
        Some([up.bid_pips?, up.ask_pips?, down.bid_pips?, down.ask_pips?])
    }

    fn quote(&self, side: SignalOutcome) -> Option<&ManagerBook> {
        match side {
            SignalOutcome::Up => self.up.as_ref(),
            SignalOutcome::Down => self.down.as_ref(),
        }
    }

    fn asset(&self, outcome: SignalOutcome) -> &str {
        match outcome {
            SignalOutcome::Up => &self.market.up_token,
            SignalOutcome::Down => &self.market.down_token,
        }
    }
}

impl From<Option<&ManagerBook>> for Quote {
    fn from(book: Option<&ManagerBook>) -> Self {
        Self {
            bid_pips: book.and_then(|b| b.bid_pips),
            ask_pips: book.and_then(|b| b.ask_pips),
            depth_at_ms: book.and_then(|b| b.depth_at_ms),
        }
    }
}

fn commit(
    owner: &mut Owner,
    events: Vec<Event>,
    cohort: &MakerCohort,
    log: &mut journal_log::Log,
) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let logged_events = log.enabled().then(|| events.clone());
    owner.apply(
        Request {
            sequence: add(owner.sequence, 1)?,
            events,
        },
        Some(cohort),
    )?;
    if let Some(events) = logged_events {
        for (event, result) in events.iter().zip(&owner.latest) {
            log.event(owner, event, result);
        }
        return Ok(());
    }
    for row in &owner.latest {
        let status = row
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if status != "known_market" && status != "pending" {
            println!(
                "{}",
                json!({"profile":owner.state.profile, "sequence":owner.sequence,"clock_ms":owner.state.now_ms,"result":row})
            );
        }
    }
    Ok(())
}

fn completions(owner: &Owner, feed: &mut ManagerFeed, settings: &Settings) -> Result<Vec<Event>> {
    let mut out = Vec::new();
    let mut preview = None;
    for (id, order) in owner
        .state
        .account
        .orders()
        .iter()
        .filter(|(_, order)| !order.terminal())
    {
        let intent = order.core().risk().intent();
        let instrument = intent.instrument();
        let (market, outcome) = owner
            .state
            .instruments
            .get(&instrument)
            .ok_or(Error::Invalid("paper pending market"))?;
        let row = owner
            .state
            .windows
            .get(market)
            .ok_or(Error::Invalid("paper pending window"))?;
        let asset = match outcome {
            super::Outcome::Up => &row.market.up_token,
            super::Outcome::Down => &row.market.down_token,
        };
        let now = now_ms()?;
        // Expiration never waits on the feed. Maker polls before due only when
        // a resting quote becomes eligible, so quiet books add no journal churn.
        let expired = now >= row.market.end_ms()?;
        let quote = if !expired && !order.simulator.eligible() {
            feed.book(asset).ok().flatten()
        } else {
            None
        };
        let observed = now_ms()?;
        let before_due = observed < order.simulator.due_ms();
        let book: Quote = quote
            .as_ref()
            .filter(|book| settings.settlement_guard.is_none() || book.fresh(observed))
            .into();
        let signal_paper = matches!(owner.state.profile, Profile::DualMm | Profile::Wvm);
        if before_due
            && !(order.simulator.can_join_bid(observed, book.into())
                && (signal_paper || quote.as_ref().is_some_and(|book| book.fresh(observed))))
        {
            continue;
        }
        let depth = if !before_due && !expired && order.simulator.uses_depth() {
            feed.depth(asset, observed).ok().flatten()
        } else {
            None
        };
        let at = now_ms()?;
        let depth = depth
            .filter(|d| settings.taker_depth_at_arrival(d.received_at_ms, order.submitted_ms, at));
        let top = depth
            .as_ref()
            .and_then(|d| {
                if intent.side() == Side::Buy {
                    d.book.best_ask()
                } else {
                    d.book.best_bid()
                }
            })
            .map(|(p, q)| (p.pips(), q.micros()));
        let executable_depth_at_ms = depth
            .filter(|_| settings.taker_arrival_ms.is_some() && top.is_some())
            .map(|d| d.received_at_ms);
        let delivery_rejected = if !before_due && !signal_paper {
            let draft = preview.get_or_insert_with(|| owner.state.clone());
            let mut simulation = order.simulator.clone();
            let level = top
                .map(|(p, q)| Qty::new(q).map(|q| (Price::new(p), q)))
                .transpose()?;
            if let Some(CalibratedResult::Fill(fill)) =
                simulation.poll(at, book.into(), level, order.full_taker)
            {
                let action = PaperAction {
                    side: intent.side(),
                    outcome: match outcome {
                        super::Outcome::Up => SignalOutcome::Up,
                        super::Outcome::Down => SignalOutcome::Down,
                    },
                    price_pips: fill.price.pips(),
                    size_micros: fill.size.micros(),
                    role: if simulation.uses_depth() {
                        PaperRole::Taker
                    } else {
                        PaperRole::Maker
                    },
                    reason: "delivery",
                };
                !signals::admit_delivery(draft, market, settings, at, order.fee_rate_ppm, action)?
            } else {
                false
            }
        } else {
            false
        };
        let event = Event::Execution {
            point: Point {
                id: *id,
                at_ms: at,
                input: Input::Poll {
                    quote: book,
                    executable_top: top,
                    executable_depth_at_ms,
                    delivery_rejected,
                },
            },
            book_prices: None,
        };
        if let Some(draft) = preview.as_mut() {
            draft.apply(event.clone())?;
        }
        out.push(event);
    }
    Ok(out)
}

fn orders(
    owner: &Owner,
    snapshot: &Snapshot,
    actions: &[PaperAction],
    fee: u32,
    at: u64,
    settings: &Settings,
) -> Result<Vec<Event>> {
    let mut id = owner.state.last_order_id;
    let mut events = Vec::new();
    for action in actions {
        id = add(id, 1)?;
        let taker = action.role == PaperRole::Taker;
        let immediate = matches!(owner.state.profile, Profile::Wvm)
            && settings.settlement_guard.is_none()
            && taker;
        let quote: Quote = snapshot.quote(action.outcome).into();
        events.push(Event::Execution {
            point: Point {
                id,
                at_ms: at,
                input: Input::Order {
                    token: snapshot.asset(action.outcome).into(),
                    side: if action.side == Side::Buy {
                        Direction::Buy
                    } else {
                        Direction::Sell
                    },
                    role: if action.role == PaperRole::Maker {
                        Role::Maker
                    } else {
                        Role::Taker
                    },
                    price_pips: action.price_pips,
                    size_micros: action.size_micros,
                    end_ms: snapshot.market.end_ms()?,
                    quote,
                    maker_sample: None,
                    fee_rate_ppm: fee,
                    full_taker: false,
                    immediate_taker: immediate,
                    taker_delay_ms: if taker {
                        settings.taker_arrival_ms
                    } else {
                        None
                    },
                },
            },
            book_prices: snapshot.prices(),
        });
        if immediate {
            events.push(Event::Execution {
                point: Point {
                    id,
                    at_ms: at,
                    input: Input::Poll {
                        quote,
                        executable_top: Some((action.price_pips, action.size_micros)),
                        executable_depth_at_ms: None,
                        delivery_rejected: false,
                    },
                },
                book_prices: None,
            });
        }
    }
    Ok(events)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Explicit paper frame dependencies"
)]
fn complete_frame(
    owner: &mut Owner,
    feed: &mut ManagerFeed,
    cohort: &MakerCohort,
    runtime: &mut sources::Workers,
    settings: &Settings,
    marks: &mut signals::Cache,
    log: &mut journal_log::Log,
    decision_ready: bool,
) -> Result<bool> {
    let completed = completions(owner, feed, settings)?;
    commit(owner, completed, cohort, log)?;
    if let Some(settlement) = runtime.settlement(&owner.state, now_ms()?)? {
        commit(owner, vec![settlement], cohort, log)?;
    }
    // The calibrated Python workers wait for their current simulated deliveries.
    if !decision_ready
        || (settings.settlement_guard.is_none()
            && owner
                .state
                .account
                .orders()
                .values()
                .any(|order| !order.terminal()))
    {
        return Ok(false);
    }
    let at = now_ms()?;
    let window = at
        .checked_div(300_000)
        .unwrap_or_default()
        .saturating_mul(300);
    if !settings.admits_window(window) {
        return Ok(true);
    }
    let log_decisions = log.enabled() && matches!(settings.rules, signals::Rules::Mm { .. });
    for &series in settings.series(owner.state.profile) {
        let Some(snapshot) = Snapshot::capture(feed, series, window)? else {
            marks.clear_quotes(series);
            if log_decisions {
                log.decision(
                    owner,
                    now_ms()?,
                    (series, window),
                    None,
                    &signals::MmDecision::held("market_not_discovered"),
                );
            }
            continue;
        };
        let at = now_ms()?;
        if at < snapshot.market.start_ms()? || at >= snapshot.market.end_ms()? {
            marks.clear_quotes(series);
            continue;
        }
        let mut open = Vec::new();
        let condition = &snapshot.market.condition_id;
        if let Some(existing) = owner.state.windows.get(condition) {
            require(
                existing.market == snapshot.market,
                "paper live market identity changed",
            )?;
        } else {
            open.push(Event::Market {
                at_ms: at,
                market: snapshot.market.clone(),
            });
        }
        if matches!(owner.state.profile, Profile::BosonaG2)
            && (5_000..=13_000).contains(&at.saturating_sub(snapshot.market.start_ms()?))
            && owner
                .state
                .windows
                .get(condition)
                .is_none_or(|row| !row.admitted)
        {
            open.push(Event::Admit {
                at_ms: at,
                condition_id: condition.clone(),
            });
        }
        commit(owner, open, cohort, log)?;
        let fee = match owner.state.profile {
            Profile::DspHydrogen | Profile::BosonaG2 => match snapshot.fee {
                Some(rate) => rate,
                None => continue,
            },
            _ if series == Series::Btc5 => settings.btc_fee_rate_ppm,
            _ => settings.eth_fee_rate_ppm,
        };
        let actions = signals::plan(&owner.state, &snapshot, fee, at, settings, runtime, marks)?;
        let events = orders(owner, &snapshot, &actions, fee, at, settings)?;
        commit(owner, events, cohort, log)?;
        if log_decisions {
            log.decision(
                owner,
                at,
                (series, window),
                Some(&snapshot),
                &marks.decision,
            );
        }
    }
    Ok(true)
}

fn configure_strategy(owner: &Owner, settings: &mut Settings) -> Result<()> {
    if let Some(strategy) = &owner.state.wvm_strategy {
        require(
            settings.mm_override_file.is_none() && settings.settlement_guard.is_some(),
            "frozen WVM strategy requires settlement guard settings and no hot overrides",
        )?;
        settings.rules = settings.rules.with_wvm_strategy(strategy)?;
        settings.risk.apply_wvm_strategy(strategy);
        settings.btc_fee_rate_ppm = strategy.fee_rate_ppm;
        settings.wvm_btc5_start_ms = Some(0);
        settings.frozen_btc5_strategy = true;
    }
    settings.configure(owner.state.profile)
}

fn configure_owner(owner: &Owner, settings: &mut Settings) -> Result<()> {
    configure_strategy(owner, settings)?;
    if settings.wvm_btc5_trial_start.is_some() {
        require(
            owner.state.windows.values().all(|row| {
                row.market.series == Series::Btc5 && settings.admits_window(row.market.start_s)
            }),
            "WVM BTC5 trial requires an isolated journal for its scheduled windows",
        )?;
    }
    Ok(())
}

pub(super) fn check(dir: &Path, mut settings: Settings) -> Result<String> {
    let owner = Owner::load(dir)?;
    configure_owner(&owner, &mut settings)?;
    MakerCohort::load(&settings.maker_samples)?;
    let revision = ManagerFeed::new(&settings.feed_socket).wait_for_update(None, 0)?;
    let mut result = json!({
        "status": "ready", "mode": "paper", "profile": owner.state.profile.name(),
        "series": settings.series(owner.state.profile), "start_at_window": settings.start_at_window,
        "stop_at_window": settings.stop_at_window, "manager_revision": revision,
    });
    if let Some(hash) = &owner.state.strategy_sha256 {
        result["wvm_strategy_sha256"] = json!(hash);
    }
    Ok(result.to_string())
}

pub(super) fn serve(dir: &Path, mut settings: Settings) -> Result<String> {
    let mut owner = match &settings.projection_file {
        Some(path) => super::projected_owner(dir, path)?,
        None => Owner::load(dir)?,
    };
    configure_owner(&owner, &mut settings)?;
    require(settings.evidence_execution.is_none() && !owner.state.evidence.enabled(),
        "evidence execution requires recorded market inputs through paper-calibrated-mm-replay or paper-calibrated-apply")?;
    let cohort = MakerCohort::load(&settings.maker_samples)?;
    let mut feed = ManagerFeed::new(&settings.feed_socket);
    let mut workers =
        sources::Workers::new(owner.state.profile, settings.series(owner.state.profile))?;
    let mut marks = signals::Cache::default();
    let mut log = journal_log::Log::new(settings.readable_journal)?;
    let start = Instant::now();
    let mut revision = None;
    let mut last_report = start;
    let mut market_errors = 0u64;
    let mut decision_after = start;
    let mut idle_decision = start;
    let same_mm_schedule = matches!(owner.state.profile, Profile::DualMm | Profile::Wvm);
    let base_rules = settings.rules;
    let mut next_override = start;
    loop {
        owner.stop.check()?;
        if settings.wvm_btc5_trial_start.is_some()
            && trial_drained(
                &owner,
                &settings,
                now_ms()?.checked_div(1_000).unwrap_or_default(),
            )
        {
            break;
        }
        if settings
            .stop_after_seconds
            .is_some_and(|limit| start.elapsed() >= Duration::from_secs(limit))
        {
            break;
        }
        let next_due = owner
            .state
            .account
            .orders()
            .values()
            .filter(|order| !order.terminal())
            .map(|order| order.simulator.due_ms())
            .min();
        if let Some(due) = next_due {
            // Match the calibrated worker's short deadline polls while an order
            // is pending. No unrelated market wake needs to delay delivery.
            let wait = due.saturating_sub(now_ms()?).clamp(1, 250);
            std::thread::sleep(Duration::from_millis(wait));
        } else {
            if let Some(left) = decision_after.checked_duration_since(Instant::now()) {
                std::thread::sleep(left);
            }
            let received = loop {
                let wait_ms = if same_mm_schedule {
                    let remaining = idle_decision.saturating_duration_since(Instant::now());
                    u32::try_from(remaining.as_millis().min(1_000))
                        .map_err(|_| Error::Invalid("paper market wait"))?
                } else {
                    250
                };
                match feed.wait_for_update(revision, wait_ms) {
                    Ok(received)
                        if same_mm_schedule
                            && Some(received) == revision
                            && wait_ms != 0
                            && Instant::now() < idle_decision =>
                    {
                        owner.stop.check()?;
                    }
                    result => break result,
                }
            };
            match received {
                Ok(received) => {
                    revision = Some(received);
                }
                Err(error) => {
                    revision = None;
                    market_errors = add(market_errors, 1)?;
                    eprintln!("paper feed idle: {error}");
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
        let tick = Instant::now();
        if let Some(path) = settings
            .mm_override_file
            .as_ref()
            .filter(|_| tick >= next_override)
        {
            next_override = tick
                .checked_add(Duration::from_secs(1))
                .ok_or(Error::Invalid("paper override deadline"))?;
            settings.rules = match super::read(path)
                .and_then(|values| base_rules.with_overrides(owner.state.profile, &values))
            {
                Ok(rules) => rules,
                Err(error) => {
                    eprintln!("paper parameter overrides temporarily unavailable: {error}");
                    base_rules
                }
            };
        }
        match complete_frame(
            &mut owner,
            &mut feed,
            &cohort,
            &mut workers,
            &settings,
            &mut marks,
            &mut log,
            Instant::now() >= decision_after,
        ) {
            Ok(true) => {
                let decided = Instant::now();
                decision_after = decided
                    .checked_add(MIN_DECISION_INTERVAL)
                    .ok_or(Error::Invalid("paper decision deadline"))?;
                idle_decision = decided
                    .checked_add(IDLE_DECISION_INTERVAL)
                    .ok_or(Error::Invalid("paper idle deadline"))?;
            }
            Ok(false) => (),
            Err(error) if matches!(error, Error::Feeds(_)) => {
                market_errors = add(market_errors, 1)?;
                eprintln!("paper feed missed snapshot: {error}");
            }
            Err(error) => return Err(error),
        }
        if last_report.elapsed() >= Duration::from_secs(5) {
            let at = now_ms()?;
            let day = at.checked_div(UTC_DAY_MS).unwrap_or_default();
            let has_past_settlement = owner.state.windows.values().any(|row| {
                row.settled_at_ms.is_some_and(|settled| {
                    settled.checked_div(UTC_DAY_MS).unwrap_or_default() < day
                })
            });
            if owner.state.account.orders().len() >= 256 || has_past_settlement {
                commit(
                    &mut owner,
                    vec![Event::Retire { at_ms: at }],
                    &cohort,
                    &mut log,
                )?;
            }
            if log.enabled() {
                log.heartbeat(&owner, at, revision, market_errors);
            } else {
                println!(
                    "{}",
                    json!({"heartbeat":true,"profile":owner.state.profile,"manager_revision":revision,
                    "sequence":owner.sequence,"market_errors":market_errors,"clock_ms":now_ms()?})
                );
            }
            last_report = Instant::now();
        }
    }
    owner.view()
}
