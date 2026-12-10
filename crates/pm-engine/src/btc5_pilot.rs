//! Activation for frozen BTC5 production candidates. Generic CLOB routes
//! remain fixture-only. The service owns heartbeats while draining its orders.
use super::*;
use crate::runtime_control::Action;
use btc5_pilot_start::{
    pilot_end, BUDGET_MICROS, PARAMETER_REF, TAKE_PROFIT_MICROS, WINDOW_COUNT, WINDOW_LOSS_MICROS,
};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

#[path = "window_stop.rs"]
pub(super) mod window_stop;

const HELD: &str = "BTC5 pilot placement held";
pub(super) const WVM_CHECK_COMPLETE: &str = "wvm-pilot-read-check-complete";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Strategy {
    DualMm,
    Wvm,
}

pub(super) struct Pilot {
    strategy: Strategy,
    shadow: bool,
    start: u64,
    end: u64,
    windows: u64,
    pub(super) window_stop: window_stop::WindowStop,
    recovery_only: bool,
    heartbeat: Option<Heartbeat>,
    resumed: bool,
    draining: bool,
    finish_logged: bool,
    drain_checkpoint_bytes: Option<u64>,
    failure: Option<&'static str>,
    next_drain_query: Instant,
    pub(super) event_log: Option<btc5_event_log::Log>,
    pub(super) shadow_plans: BTreeMap<u64, u64>,
    last_window: Option<u64>,
    last_hedge_second: Option<u64>,
    last_hedge_reason: Option<&'static str>,
}

impl Pilot {
    pub(super) fn arm(
        account: &Account,
        client: &pm_venue::ClobClient,
        strategy: Strategy,
        allow_recovery: bool,
        now: u64,
    ) -> Result<Self> {
        // ClobClient already restricts TLS clients to the production CLOB.
        // Its canonical binding includes the explicit HTTPS port.
        require(!client.is_loopback(), "BTC5 pilot production CLOB required")?;
        Self::plan(account, strategy, allow_recovery, now)
    }

    pub(super) fn arm_shadow(
        account: &Account,
        client: &pm_venue::ClobClient,
        profile: &crate::wvm_strategy::Strategy,
        now: u64,
    ) -> Result<Self> {
        require(
            client.is_loopback() && account.opening.clob.as_ref() == Some(client.binding()),
            "WVM shadow requires a separately enrolled loopback CLOB journal",
        )?;
        Self::plan_for(account, Strategy::Wvm, false, now, Some(profile))
    }

    pub(super) fn live_wvm(&self) -> bool {
        self.strategy == Strategy::Wvm && !self.shadow
    }

    pub(super) fn is_shadow(&self) -> bool {
        self.shadow
    }

    fn plan(account: &Account, strategy: Strategy, allow_recovery: bool, now: u64) -> Result<Self> {
        Self::plan_for(account, strategy, allow_recovery, now, None)
    }

    fn plan_for(
        account: &Account,
        strategy: Strategy,
        allow_recovery: bool,
        now: u64,
        shadow_profile: Option<&crate::wvm_strategy::Strategy>,
    ) -> Result<Self> {
        use crate::strategy_runtime::lifecycle::WvmBtc5;
        let state = account.automation.as_ref().ok_or(Error::Invalid(HELD))?;
        let policy = &state.cycle.as_ref().ok_or(Error::Invalid(HELD))?.policy;
        let start = policy.btc5_trial_start_s.ok_or(Error::Invalid(HELD))?;
        let only_checked = shadow_profile.is_none()
            && strategy == Strategy::Wvm
            && account.runtime.as_ref().is_some_and(|r| {
                r.action == Action::Shutdown
                    && r.request_id == WVM_CHECK_COMPLETE
                    && r.reason == WVM_CHECK_COMPLETE
            });
        let fresh =
            (account.runtime.is_none() || only_checked) && account.execution.orders().is_empty();
        let (end, windows, valid) = match strategy {
            Strategy::DualMm => {
                let limits = policy.dual_mm_btc5.as_ref().ok_or(Error::Invalid(HELD))?;
                (
                    pilot_end(start)?,
                    WINDOW_COUNT,
                    !state.config.wvm_btc5()
                        && state.config.parameter_ref == PARAMETER_REF
                        && state.config.params.total_cost_micros == BUDGET_MICROS
                        && state.config.params.market_cost_micros == BUDGET_MICROS
                        && limits.cumulative_loss_micros == BUDGET_MICROS
                        && limits.window_loss_micros == WINDOW_LOSS_MICROS
                        && limits.take_profit_micros == TAKE_PROFIT_MICROS
                        && limits.defensive_loss_micros.is_none()
                        && limits.fee_rate_ppm == 50_000
                        && policy.quote_delay_s == 0
                        && policy.quote_cutoff_s == 10,
                )
            }
            Strategy::Wvm => {
                let limits = policy.wvm_btc5.as_ref().ok_or(Error::Invalid(HELD))?;
                limits.check()?;
                let parameters_match = if let Some(profile) = shadow_profile {
                    state.config.parameter_ref == profile.shadow_reference()?
                        && state.config.params == profile.execution_params(limits.total_cost_micros)
                        && policy.quote_delay_s == 0
                        && policy.quote_cutoff_s == 30
                } else {
                    state.config.parameter_ref == WvmBtc5::PARAMETER_REF
                        && state.config.params == limits.params()
                };
                (
                    policy.trial_end().ok_or(Error::Invalid(HELD))?,
                    limits.window_count,
                    state.config.wvm_btc5() && parameters_match && state.parameters.is_none(),
                )
            }
        };
        let recovery_only = strategy == Strategy::Wvm && allow_recovery && !fresh;
        require(
            valid
                && account.opening.identity.is_some_and(|i| {
                    i.protocol_version == 3 && i.chain_id == 137 && i.signature_type == 3
                })
                && ((fresh && now < start) || recovery_only),
            "BTC5 requires a frozen pilot or shadow journal and a future start",
        )?;
        Ok(Self {
            strategy,
            shadow: shadow_profile.is_some(),
            start,
            end,
            windows,
            window_stop: Default::default(),
            recovery_only,
            heartbeat: None,
            resumed: false,
            draining: false,
            finish_logged: false,
            drain_checkpoint_bytes: None,
            failure: None,
            next_drain_query: Instant::now(),
            event_log: None,
            shadow_plans: BTreeMap::new(),
            last_window: None,
            last_hedge_second: None,
            last_hedge_reason: None,
        })
    }

    pub(super) fn needs_opening_checks(&self) -> bool {
        self.strategy == Strategy::Wvm && !self.recovery_only && !self.shadow
    }

    pub(super) fn allow_placement(&self) -> Result<()> {
        let now = transport::timestamp()?;
        require(
            self.resumed
                && !self.recovery_only
                && !self.draining
                && !self.window_stop.reached(now)
                && (self.start..self.end).contains(&now)
                && self.heartbeat.as_ref().is_some_and(Heartbeat::fresh),
            HELD,
        )
    }

    pub(super) fn start_drain(
        &mut self,
        engine: &mut Engine,
        uid: u32,
        reason: &'static str,
        failure: Option<&'static str>,
    ) -> Result<()> {
        if self.failure.is_none() {
            self.failure = failure;
        }
        if !self.draining {
            self.draining = true;
            eprintln!("BTC5 STOP | {reason} | reconciling exchange orders");
            if !engine
                .account
                .runtime
                .as_ref()
                .is_some_and(|r| r.cancel_all)
            {
                engine.runtime_control(Action::CancelAll, uid, reason, reason)?;
            }
        }
        Ok(())
    }

    pub(super) fn advance(
        &mut self,
        engine: &mut Engine,
        client: &Arc<pm_venue::ClobClient>,
        uid: u32,
        ready: bool,
        feed: Option<&mut super::automation_service::Feed>,
    ) -> Result<bool> {
        let now = transport::timestamp()?;
        let heartbeat_failed = self.heartbeat.as_ref().is_some_and(Heartbeat::failed);
        if !self.draining {
            if self.recovery_only {
                self.start_drain(engine, uid, "wvm-pilot-recovery-only", None)?;
            } else if self.strategy == Strategy::Wvm
                && engine
                    .account
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.cancel_all)
            {
                self.start_drain(engine, uid, "wvm-pilot-operator-stop", None)?;
            } else if self.strategy == Strategy::Wvm
                && !engine.account.financial_pending()
                && engine.account.wvm_loss_limit_reached()?
            {
                self.start_drain(engine, uid, "wvm-pilot-loss-limit", None)?;
            } else if heartbeat_failed {
                self.start_drain(
                    engine,
                    uid,
                    "btc5-pilot-heartbeat-failed",
                    Some("BTC5 pilot stopped after heartbeat failure"),
                )?;
            } else if self.window_stop.reached(now) {
                self.start_drain(engine, uid, "btc5-operator-window-ended", None)?;
            } else if now >= self.end {
                self.start_drain(engine, uid, "btc5-pilot-time-limit", None)?;
            }
        }
        if self.draining {
            if engine
                .account
                .runtime
                .as_ref()
                .is_some_and(|r| r.cancel_all)
            {
                return Ok(false);
            }
            if !self.finish_logged {
                if Instant::now() < self.next_drain_query {
                    return Ok(false);
                }
                self.next_drain_query = Instant::now()
                    .checked_add(Duration::from_secs(5))
                    .ok_or(Error::Invalid("BTC5 drain retry deadline"))?;
                if clob_test::check_empty_venue(Transport::Authenticated(client), now).is_err() {
                    eprintln!("BTC5 DRAIN | waiting for CLOB to confirm zero orders");
                    return Ok(false);
                }
                self.heartbeat.take();
                eprintln!("BTC5 DRAINED | CLOB confirms zero open orders");
                self.finish_logged = true;
            }
            // The venue has confirmed no working orders. An external settlement
            // can take much longer than the actual pilot. Bound its replay tail.
            if self.live_wvm() && !engine.wvm_wal_pending() && !engine.wvm_transport_pending() {
                let bytes = engine.writer.journal_bytes()?;
                if self
                    .drain_checkpoint_bytes
                    .is_none_or(|last| bytes.saturating_sub(last) >= 32 * 1024 * 1024)
                {
                    engine.finish_wvm_audits()?;
                    match feed {
                        Some(feed) => feed.save_drain_checkpoint(engine)?,
                        None => super::live_checkpoint::save_at_rest(engine)?,
                    }
                    self.drain_checkpoint_bytes = Some(bytes);
                }
            }
            if engine.account.financial_pending() {
                return Ok(false);
            }
            if self.strategy == Strategy::Wvm
                && self.failure.is_none()
                && engine.account.wvm_waiting_for_resolution()?
            {
                return Ok(false);
            }
            if self.live_wvm() && self.failure.is_none() {
                let account = &engine.account;
                for token in account.instrument_ids() {
                    let shares = account
                        .execution
                        .book()
                        .ledger(token)?
                        .settled_shares()
                        .micros();
                    let loser_cut = if shares > 0 {
                        let Some(height) = account.wvm_custody_cut(token)? else {
                            return Ok(false);
                        };
                        Some(height)
                    } else {
                        None
                    };
                    let cut = account
                        .redemptions
                        .iter()
                        .filter(|r| r.positions.iter().any(|p| p.instrument == token.bytes()))
                        .map(|r| r.block_number)
                        .chain(loser_cut)
                        .max();
                    if let Some(height) = cut {
                        let snapshot = account
                            .instrument(token)?
                            .balances
                            .as_ref()
                            .map(|b| b.state.snapshot());
                        if !snapshot.is_some_and(|s| {
                            s.healthy_reads >= 2
                                && s.last.is_some_and(|r| {
                                    now.checked_sub(r.observed_at)
                                        .is_some_and(|age| age <= pm_reconcile::FRESH_SECONDS)
                                        && r.height >= height
                                        && r.balances.shares == shares
                                        && r.balances.cash
                                            == account.execution.book().settled_cash().micros()
                                })
                        }) {
                            return Ok(false);
                        }
                    }
                }
                eprintln!("WVM CUSTODY | {}", account.wvm_custody_report()?);
            }
            engine.runtime_control(
                Action::Shutdown,
                uid,
                "btc5-pilot-closed",
                "btc5-pilot-closed",
            )?;
            if let Some(failure) = self.failure {
                return Err(Error::Invalid(failure));
            }
            return Ok(true);
        }
        if self.heartbeat.is_none() && self.check_readiness(engine, ready)? {
            if self.needs_opening_checks() {
                pm_venue::polymarket_api_region()?;
            }
            client.require_opening_enabled(now)?;
            clob_test::check_empty_venue(Transport::Authenticated(client), now)?;
            if !self.shadow {
                mark_started(&engine.directory)?;
            }
            self.heartbeat = Some(Heartbeat::start(Arc::clone(client))?);
        }
        if !self.resumed && self.heartbeat.as_ref().is_some_and(Heartbeat::fresh) {
            if self.strategy == Strategy::Wvm {
                require(
                    transport::timestamp()? < self.start,
                    "WVM pilot missed the scheduled open",
                )?;
            }
            let parameter_ref = engine
                .account
                .automation
                .as_ref()
                .ok_or(Error::Invalid(HELD))?
                .config
                .parameter_ref
                .clone();
            engine.runtime_control(Action::Resume, uid, "btc5-pilot-resume", &parameter_ref)?;
            if !self.shadow && std::env::var_os("NOTIFY_SOCKET").is_some() {
                require(
                    std::process::Command::new("/usr/bin/systemd-notify")
                        .arg("--ready")
                        .status()?
                        .success(),
                    "BTC5 pilot readiness notification failed",
                )?;
            }
            self.resumed = true;
            eprintln!(
                "BTC5 ARMED | mode={} | {} windows | start unix={} | end unix={}",
                if self.shadow { "shadow" } else { "live" },
                self.windows,
                self.start,
                self.end
            );
        }
        require(
            self.resumed || now < self.start,
            "BTC5 pilot missed first window awaiting CLOB heartbeat",
        )?;
        if self.resumed && (self.start..self.end).contains(&now) {
            let window = now.saturating_sub(now % 300);
            if self.last_window != Some(window) {
                self.last_window = Some(window);
                self.last_hedge_reason = None;
                if let Some(log) = &self.event_log {
                    log.window(
                        window,
                        (window.saturating_sub(self.start) / 300).saturating_add(1),
                        self.windows,
                    );
                }
            }
            if let Some(log) = self
                .event_log
                .as_ref()
                .filter(|_| self.strategy == Strategy::DualMm)
            {
                if self.last_hedge_second != Some(now) {
                    self.last_hedge_second = Some(now);
                    let reason = match engine.account.btc5_hedge_observation(window) {
                        Ok(reason) => reason,
                        Err(_) => Some("diagnostic_unavailable"),
                    };
                    if self.last_hedge_reason != reason {
                        self.last_hedge_reason = reason;
                        log.hedge(window, reason.unwrap_or("no_confirmed_imbalance"));
                    }
                }
            }
        }
        Ok(false)
    }

    pub(super) fn check_readiness(&self, engine: &Engine, scanned: bool) -> Result<bool> {
        let account = &engine.account;
        let mut hold = if !scanned {
            Some("BTC5 pilot waiting for initial recovery and trade scan")
        } else if engine.time_lease.is_none() {
            Some("BTC5 pilot waiting for verified CLOB clock")
        } else if account.alarm || engine.placement_hold || account.financial_pending() {
            Some("BTC5 pilot account reconciliation held")
        } else {
            None
        };
        if hold.is_none() {
            for token in account.instrument_ids() {
                if account
                    .balance_budget_for(token)?
                    .is_none_or(|b| b.cash < 5_000_000)
                {
                    hold = Some("BTC5 pilot waiting for verified balances");
                    break;
                }
                if account
                    .authorization_budget_for(token)?
                    .is_none_or(|b| b.cash < 5_000_000)
                {
                    hold = Some("BTC5 pilot waiting for verified collateral authorization");
                    break;
                }
            }
        }
        if let Some(reason) = hold {
            require(transport::timestamp()? < self.start, reason)?;
        }
        Ok(hold.is_none())
    }
}

fn mark_started(journal: &Path) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let state = PathBuf::from(std::env::var_os("STATE_DIRECTORY").ok_or(Error::Invalid(
        "BTC5 pilot requires a durable systemd state directory",
    ))?)
    .canonicalize()?;
    let journal = journal.canonicalize()?;
    require(
        journal.parent() == Some(state.as_path()),
        "BTC5 pilot journal must be in its state directory",
    )?;
    let mut marker = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(state.join("started"))?;
    writeln!(marker, "{}", journal.display())?;
    marker.sync_all()?;
    fs::File::open(state)?.sync_all()?;
    Ok(())
}

impl Engine {
    pub(super) fn automatic_placement_route(&self, transport: Transport<'_>) -> Result<()> {
        if let Some(pilot) = self.btc5_pilot.as_ref().filter(|pilot| pilot.is_shadow()) {
            require(
                matches!(transport, Transport::Authenticated(client) if client.is_loopback()),
                "WVM shadow cannot dispatch to a remote venue",
            )?;
            return pilot.allow_placement();
        }
        if transport.placement_gate().is_ok() {
            return Ok(());
        }
        self.btc5_pilot
            .as_ref()
            .ok_or(Error::Invalid(HELD))?
            .allow_placement()
    }
}

struct Heartbeat {
    origin: Instant,
    last_ms: Arc<AtomicU64>,
    _stop: Sender<()>,
}

impl Heartbeat {
    fn start(client: Arc<pm_venue::ClobClient>) -> Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let origin = Instant::now();
        let last_ms = Arc::new(AtomicU64::new(0));
        let worker = Arc::clone(&last_ms);
        std::thread::Builder::new()
            .name("btc5-clob-heartbeat".into())
            .spawn(move || {
                let mut id = String::new();
                loop {
                    let started = Instant::now();
                    let result = visit(&client, &id);
                    match result {
                        Ok(next) => {
                            id = next;
                            worker.store(elapsed_ms(origin, started), Ordering::Release);
                        }
                        Err(_) => {
                            worker.store(u64::MAX, Ordering::Release);
                            break;
                        }
                    }
                    let wait = Duration::from_secs(2).saturating_sub(started.elapsed());
                    if !matches!(
                        stopped.recv_timeout(wait),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            origin,
            last_ms,
            _stop: stop,
        })
    }

    fn fresh(&self) -> bool {
        let last = self.last_ms.load(Ordering::Acquire);
        last != 0
            && last != u64::MAX
            && elapsed_ms(self.origin, Instant::now()).saturating_sub(last) <= 4500
    }

    fn failed(&self) -> bool {
        let last = self.last_ms.load(Ordering::Acquire);
        last == u64::MAX
            || (last != 0 && !self.fresh())
            || (last == 0 && self.origin.elapsed() > Duration::from_secs(7))
    }
}

fn elapsed_ms(origin: Instant, now: Instant) -> u64 {
    u64::try_from(now.duration_since(origin).as_millis())
        .unwrap_or(u64::MAX - 1)
        .max(1)
}

fn visit(client: &pm_venue::ClobClient, id: &str) -> Result<String> {
    let (accepted, next) = client.heartbeat(id, transport::timestamp()?)?;
    if accepted {
        return Ok(next);
    }
    let (accepted, next) = client.heartbeat(&next, transport::timestamp()?)?;
    require(accepted, "CLOB heartbeat could not resynchronize")?;
    Ok(next)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{
        automation::{cycle, Event, Input as FeedInput},
        strategy_runtime::{
            config::{Config, Market, Symbol},
            lifecycle::{Policy, WvmBtc5},
        },
    };

    const START: u64 = 1200;

    fn account() -> Account {
        let mut identity = crate::identity::Identity::legacy().unwrap();
        identity.protocol_version = 3;
        identity.exchange = hex::decode(pm_venue::EXCHANGE_V3.trim_start_matches("0x"))
            .unwrap()
            .try_into()
            .unwrap();
        identity.signature_type = 3;
        let account = Account::new(Opening {
            version: 6,
            cash: 20_000_000,
            token: "1234".into(),
            tick: "0.01".into(),
            identity: Some(identity),
            clob: Some(pm_venue::ClobBinding {
                origin: "http://127.0.0.1:9".into(),
                owner_sha256: [7; 32],
            }),
            portfolio: Some(
                ["1234", "5678"]
                    .into_iter()
                    .map(|token| crate::instruments::Config {
                        token: token.into(),
                        tick: "0.01".into(),
                    })
                    .collect(),
            ),
        })
        .unwrap();
        let guard = WvmBtc5 {
            window_count: 8,
            total_cost_micros: 20_000_000,
            window_loss_micros: Some(5_000_000),
            cumulative_loss_micros: Some(10_000_000),
        };
        let config = Config {
            paired_version: 1,
            policy: "wvm-btc5-v1".into(),
            parameter_ref: WvmBtc5::PARAMETER_REF.into(),
            cash_micros: 20_000_000,
            optimistic: false,
            params: guard.params(),
            markets: vec![Market {
                id: 1,
                symbol: Symbol::Btc,
                start_s: START,
                quote_start_s: START,
                quote_end_s: START.saturating_add(270),
                up: "1234".into(),
                down: "5678".into(),
                tick_pips: 100,
                min_qty_micros: 5_000_000,
            }],
        };
        let (account, _) = account
            .plan_automation(Event {
                sequence: 1,
                at_ms: 1_000_000,
                input: FeedInput::Bind {
                    config,
                    namespace: [7; 32],
                },
            })
            .unwrap();
        let policy = Policy {
            version: 3,
            symbols: vec![Symbol::Btc],
            gamma_origin: "http://127.0.0.1:7".into(),
            data_origin: "http://127.0.0.1:8".into(),
            book_provider: [8; 32],
            quote_delay_s: 0,
            quote_cutoff_s: 30,
            settlement_delay_ms: 1000,
            btc5_trial_start_s: Some(START),
            dual_mm_btc5: None,
            wvm_btc5: Some(guard),
        };
        account
            .plan_automation(Event {
                sequence: 2,
                at_ms: 1_000_000,
                input: FeedInput::Cycle {
                    source: Box::new(cycle::Input::Start { policy }),
                },
            })
            .unwrap()
            .0
    }

    #[test]
    fn wvm_schedule_arms_only_for_the_frozen_policy_and_before_open() {
        let mut account = account();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/discovery_auth.json")).unwrap();
        let credentials = pm_venue::ApiCredentials::from_json(
            &serde_json::to_vec(&fixture["credentials"]).unwrap(),
        )
        .unwrap();
        let client = pm_venue::ClobClient::new("https://clob.polymarket.com", credentials).unwrap();
        assert_eq!(client.binding().origin, "https://clob.polymarket.com:443");
        let pilot = Pilot::arm(&account, &client, Strategy::Wvm, true, 1000).unwrap();
        assert_eq!(pilot.windows, 8);
        assert_eq!(pilot.end, 3600);
        let policy = &account
            .automation
            .as_ref()
            .unwrap()
            .cycle
            .as_ref()
            .unwrap()
            .policy;
        assert!(policy.allows_market_start(3300));
        assert!(!policy.allows_market_start(3600));
        assert!(Pilot::plan(&account, Strategy::DualMm, false, 1000).is_err());
        assert!(Pilot::plan(&account, Strategy::Wvm, false, START).is_err());
        account
            .automation
            .as_mut()
            .unwrap()
            .config
            .params
            .maker_edge_ppt = 19_000_000_000;
        assert!(Pilot::plan(&account, Strategy::Wvm, false, 1000).is_err());
    }

    #[test]
    fn wvm_shadow_seals_the_profile_and_loopback_binding() {
        let mut account = account();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/discovery_auth.json")).unwrap();
        let credentials = || {
            pm_venue::ApiCredentials::from_json(
                &serde_json::to_vec(&fixture["credentials"]).unwrap(),
            )
            .unwrap()
        };
        let local = pm_venue::ClobClient::new("http://127.0.0.1:9", credentials()).unwrap();
        let remote =
            pm_venue::ClobClient::new("https://clob.polymarket.com", credentials()).unwrap();
        let profile = crate::wvm_strategy::Strategy {
            base_qty_micros: 15_000_000,
            ..Default::default()
        };
        account.opening.clob = Some(local.binding().clone());
        let state = account.automation.as_mut().unwrap();
        state.config.params = profile.execution_params(20_000_000);
        state.config.parameter_ref = profile.shadow_reference().unwrap();

        let shadow = Pilot::arm_shadow(&account, &local, &profile, 1000).unwrap();
        assert!(shadow.is_shadow());
        assert!(!shadow.needs_opening_checks());
        assert!(Pilot::arm_shadow(&account, &remote, &profile, 1000).is_err());
        assert!(Pilot::arm_shadow(&account, &local, &Default::default(), 1000).is_err());
        assert!(Pilot::arm_shadow(&account, &local, &profile, START).is_err());
        assert!(Pilot::plan(&account, Strategy::Wvm, false, 1000).is_err());
    }

    #[test]
    fn wvm_bounds_order_salt_for_new_journals_and_retains_legacy_hash_inputs() {
        use crate::strategy_runtime::{
            cycle_source::CycleConfig, lifecycle::WVM_SAFE_SALT_VERSION,
        };
        let mut source = serde_json::json!({
            "gamma_origin": "http://127.0.0.1:7",
            "data_origin": "http://127.0.0.1:8",
            "market_endpoint": "wss://ws-subscriptions-clob.polymarket.com/ws/market",
            "btc5_fixed_cent_grid": true,
            "btc5_trial_start_s": START,
            "quote_delay_s": 0,
            "quote_cutoff_s": 30,
            "settlement_delay_ms": 1000,
            "wvm_btc5": {
                "window_count": 8, "total_cost_micros": 20_000_000,
                "window_loss_micros": 5_000_000, "cumulative_loss_micros": 10_000_000,
            },
        });
        let policy = |value| {
            serde_json::from_value::<CycleConfig>(value)
                .unwrap()
                .policy_for_symbols(&[pm_feeds::ReferenceSymbol::Btc])
                .unwrap()
        };
        let legacy = policy(source.clone());
        source["wvm_safe_order_salt"] = true.into();
        let updated = policy(source);
        assert_eq!(legacy.version, 3);
        assert_eq!(updated.version, WVM_SAFE_SALT_VERSION);
        assert!(updated.accepts_depth_tick(100, 10));

        for raw in [0, 1 << 52, u64::MAX, 15_857_599_051_949_719_004] {
            assert_eq!(legacy.order_salt(raw), raw);
            let salt = updated.order_salt(raw);
            assert!((1 << 52..1 << 53).contains(&salt));
            let wire = serde_json::json!({ "salt": salt });
            assert_eq!(wire["salt"].as_i64(), i64::try_from(salt).ok());
            assert_eq!(wire["salt"].as_f64().unwrap() as u64, salt);
        }
    }

    #[test]
    fn a_completed_read_check_can_arm_but_an_interrupted_run_only_recovers() {
        let mut account = account();
        account.runtime = Some(crate::runtime_control::State {
            session: 1,
            paused: true,
            cancel_all: false,
            maintenance: true,
            actor_uid: 501,
            at: 1000,
            action: Action::Shutdown,
            request_id: WVM_CHECK_COMPLETE.into(),
            reason: WVM_CHECK_COMPLETE.into(),
        });
        assert!(Pilot::plan(&account, Strategy::Wvm, true, 1000)
            .unwrap()
            .needs_opening_checks());
        account.runtime.as_mut().unwrap().action = Action::Resume;
        assert!(Pilot::plan(&account, Strategy::Wvm, false, 1300).is_err());
        let recovery = Pilot::plan(&account, Strategy::Wvm, true, 1300).unwrap();
        assert!(recovery.recovery_only);
        assert!(recovery.allow_placement().is_err());
    }
}
