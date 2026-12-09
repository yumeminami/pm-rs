//! Activation for one frozen BTC5 production candidate. Generic CLOB routes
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

const HELD: &str = "BTC5 pilot placement held";

pub(super) struct Pilot {
    start: u64,
    end: u64,
    heartbeat: Option<Heartbeat>,
    resumed: bool,
    draining: bool,
    finish_logged: bool,
    failure: Option<&'static str>,
    next_drain_query: Instant,
    pub(super) event_log: Option<btc5_event_log::Log>,
    last_window: Option<u64>,
    last_hedge_second: Option<u64>,
    last_hedge_reason: Option<&'static str>,
}

impl Pilot {
    pub(super) fn arm(account: &Account, client: &pm_venue::ClobClient) -> Result<Self> {
        let strategy = account.automation.as_ref().ok_or(Error::Invalid(HELD))?;
        let policy = &strategy.cycle.as_ref().ok_or(Error::Invalid(HELD))?.policy;
        let limits = policy.dual_mm_btc5.as_ref().ok_or(Error::Invalid(HELD))?;
        let start = policy.btc5_trial_start_s.ok_or(Error::Invalid(HELD))?;
        require(
            !client.is_loopback()
                && !strategy.config.wvm_btc5()
                && account.opening.identity.is_some_and(|i| {
                    i.protocol_version == 3 && i.chain_id == 137 && i.signature_type == 3
                })
                && strategy.config.parameter_ref == PARAMETER_REF
                && strategy.config.params.total_cost_micros == BUDGET_MICROS
                && strategy.config.params.market_cost_micros == BUDGET_MICROS
                && limits.cumulative_loss_micros == BUDGET_MICROS
                && limits.window_loss_micros == WINDOW_LOSS_MICROS
                && limits.take_profit_micros == TAKE_PROFIT_MICROS
                && limits.defensive_loss_micros.is_none()
                && limits.fee_rate_ppm == 50_000
                && policy.quote_delay_s == 0
                && policy.quote_cutoff_s == 10
                && account.runtime.is_none()
                && account.execution.orders().is_empty()
                && transport::timestamp()? < start,
            "production BTC5 requires a fresh and frozen pilot journal",
        )?;
        Ok(Self {
            start,
            end: pilot_end(start)?,
            heartbeat: None,
            resumed: false,
            draining: false,
            finish_logged: false,
            failure: None,
            next_drain_query: Instant::now(),
            event_log: None,
            last_window: None,
            last_hedge_second: None,
            last_hedge_reason: None,
        })
    }

    pub(super) fn allow_placement(&self) -> Result<()> {
        require(
            self.resumed
                && !self.draining
                && (self.start..self.end).contains(&transport::timestamp()?)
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
            engine.runtime_control(Action::CancelAll, uid, reason, reason)?;
        }
        Ok(())
    }

    pub(super) fn advance(
        &mut self,
        engine: &mut Engine,
        client: &Arc<pm_venue::ClobClient>,
        uid: u32,
        ready: bool,
    ) -> Result<bool> {
        let now = transport::timestamp()?;
        let heartbeat_failed = self.heartbeat.as_ref().is_some_and(Heartbeat::failed);
        if !self.draining && (now >= self.end || heartbeat_failed) {
            if heartbeat_failed {
                self.start_drain(
                    engine,
                    uid,
                    "btc5-pilot-heartbeat-failed",
                    Some("BTC5 pilot stopped after heartbeat failure"),
                )?;
            } else {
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
            if engine.account.financial_pending() {
                return Ok(false);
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
            client.require_opening_enabled(now)?;
            clob_test::check_empty_venue(Transport::Authenticated(client), now)?;
            mark_started(&engine.directory)?;
            self.heartbeat = Some(Heartbeat::start(Arc::clone(client))?);
        }
        if !self.resumed && self.heartbeat.as_ref().is_some_and(Heartbeat::fresh) {
            engine.runtime_control(Action::Resume, uid, "btc5-pilot-resume", PARAMETER_REF)?;
            if std::env::var_os("NOTIFY_SOCKET").is_some() {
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
                "BTC5 ARMED | {WINDOW_COUNT} windows | start unix={} | end unix={}",
                self.start, self.end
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
                    );
                }
            }
            if let Some(log) = &self.event_log {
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
        if transport.placement_gate().is_ok() {
            return Ok(());
        }
        let pilot = self.btc5_pilot.as_ref().ok_or(Error::Invalid(HELD))?;
        pilot.allow_placement()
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
