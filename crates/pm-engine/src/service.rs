//! Serial runtime owner. Poll one order per interval; never replay a POST permit.
use super::*;
use crate::{
    control_socket::{self, Work},
    runtime_control::{self, Action, State},
};
use pm_ctl::{Action as Command, Response};
use std::{
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

const ORDER_LIMIT: usize = 512;
pub(super) enum Mode {
    Standard,
    #[cfg(all(unix, feature = "auto-strategy"))]
    Pilot,
    #[cfg(all(unix, feature = "auto-strategy"))]
    PilotCheck,
    #[cfg(all(unix, feature = "auto-strategy"))]
    PilotObserve,
    #[cfg(all(unix, feature = "auto-strategy"))]
    WvmPilot,
    #[cfg(all(unix, feature = "auto-strategy"))]
    WvmPilotCheck,
    #[cfg(all(unix, feature = "auto-strategy"))]
    WvmShadow(crate::wvm_strategy::Strategy),
}
impl Mode {
    fn read_only(&self) -> bool {
        match self {
            #[cfg(all(unix, feature = "auto-strategy"))]
            Self::PilotCheck | Self::PilotObserve | Self::WvmPilotCheck => true,
            _ => false,
        }
    }

    #[cfg(all(unix, feature = "auto-strategy"))]
    fn pilot_run(&self) -> bool {
        matches!(self, Self::Pilot | Self::WvmPilot | Self::WvmShadow(_))
    }

    #[cfg(all(unix, feature = "auto-strategy"))]
    fn wvm_dispatch(&self) -> bool {
        matches!(self, Self::WvmPilot | Self::WvmShadow(_))
    }

    #[cfg(all(unix, feature = "auto-strategy"))]
    fn pilot_check(&self) -> bool {
        matches!(self, Self::PilotCheck | Self::WvmPilotCheck)
    }
}
/// A ready WVM placement can take one due poll's turn. Keep the original
/// deadline until that poll runs, including across a transport completion.
struct PollSchedule {
    due: Instant,
    owed: bool,
}
impl PollSchedule {
    fn advance(&mut self, interval: Duration) -> Result<()> {
        self.due = Instant::now()
            .checked_add(interval)
            .ok_or(Error::Invalid("poll deadline"))?;
        self.owed = false;
        Ok(())
    }
    #[cfg(feature = "auto-strategy")]
    fn transport_finished(
        &mut self,
        operation: pm_venue::Operation,
        interval: Duration,
    ) -> Result<()> {
        // Give a slow lookup's result a turn. Order traffic cannot postpone polling.
        if operation == pm_venue::Operation::Get && !self.owed {
            self.advance(interval)?;
        }
        Ok(())
    }
    fn take_turn(&mut self, now: Instant, prefer_place: bool) -> bool {
        if now < self.due {
            return false;
        }
        if prefer_place && !self.owed {
            self.owed = true;
            return false;
        }
        true
    }
}
#[cfg(all(test, feature = "auto-strategy"))]
#[test]
fn completed_transport_preserves_reconciliation_turn() {
    use pm_venue::Operation::{Delete, Get, Post};
    let now = Instant::now();
    let interval = Duration::from_secs(1);
    let mut poll = PollSchedule {
        due: now,
        owed: false,
    };
    for op in [Post, Delete] {
        poll.transport_finished(op, interval).unwrap();
        assert_eq!(poll.due, now);
    }
    assert!(!poll.take_turn(now, true));
    for op in [Post, Delete, Get] {
        poll.transport_finished(op, interval).unwrap();
        assert!(poll.take_turn(now, true));
    }
    poll.advance(interval).unwrap();
    poll.transport_finished(Get, interval).unwrap();
    assert!(poll.due > now);
}
#[test]
fn a_placement_can_yield_a_due_poll_only_once() {
    let now = Instant::now();
    let mut poll = PollSchedule {
        due: now,
        owed: false,
    };
    assert!(!poll.take_turn(now, true));
    assert!(poll.owed);
    assert!(poll.take_turn(now, true));
    poll.advance(Duration::from_secs(1)).unwrap();
    assert!(!poll.owed);
    assert!(!poll.take_turn(now, true));
    let due = poll.due;
    assert!(poll.take_turn(due, false));
}
#[cfg(test)]
#[path = "runtime_replay_tests.rs"]
mod tests;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    socket: String,
    poll_ms: u64,
    transport: Route,
    #[serde(default)]
    maintenance: Option<maintenance::Config>,
    #[cfg(feature = "market-stream")]
    #[serde(default)]
    book_feed: Option<pm_feeds::StreamConfig>,
    #[cfg(feature = "auto-strategy")]
    #[serde(default)]
    strategy_sources: Option<automation_service::Config>,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Route {
    Mock { address: String },
    Clob { config: String },
}

impl Engine {
    pub(super) fn runtime_control(
        &mut self,
        action: Action,
        uid: u32,
        id: &str,
        reason: &str,
    ) -> Result<()> {
        let previous = self.account.runtime.as_ref();
        let old_session = previous.map_or(0, |r| r.session);
        let session = if action == Action::Start {
            old_session
                .checked_add(1)
                .ok_or(Error::Invalid("runtime session exhausted"))?
        } else {
            old_session
        };
        let record = runtime_control::plan(
            previous,
            State {
                maintenance: false,
                session,
                paused: true,
                cancel_all: false,
                action,
                actor_uid: uid,
                request_id: id.into(),
                reason: reason.into(),
                at: transport::timestamp()?,
            },
        )?;
        if action == Action::CancelAllFinished {
            require(
                self.account
                    .execution
                    .orders()
                    .values()
                    .all(|o| o.terminal()),
                "cancel-all still has active orders",
            )?;
        }
        append(&mut self.writer, 9, &record)?;
        checkpoint("before-runtime-control-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-runtime-control-commit")?;
        runtime_control::apply(&mut self.account.runtime, &record)?;
        #[cfg(feature = "auto-strategy")]
        if action == Action::Start {
            self.account.redemption_balances.clear();
        }
        #[cfg(feature = "auto-strategy")]
        if let Some(strategy) = self.account.automation.as_ref() {
            use crate::automation::Input as Source;
            use crate::strategy_runtime::clock::Clock;
            let floor = strategy.now;
            let input = match action {
                Action::Start => Some(Source::Restart),
                Action::Pause | Action::Shutdown | Action::CancelAll => Some(Source::Pause),
                Action::Resume => Some(Source::Resume),
                _ => None,
            };
            if let Some(input) = input {
                let now = if matches!(input, Source::Pause) {
                    // An administrative pause can fence the last committed
                    // strategy instant even if UTC is temporarily unqualified.
                    floor
                } else {
                    Clock::new(0)?.now()?
                };
                self.automation_event(now, input)?;
            }
        }
        Ok(())
    }
    fn service_info(&self) -> Result<serde_json::Value> {
        let mut info: serde_json::Value =
            serde_json::from_str(&self.account.summary(self.placement_hold)?)?;
        let object = info
            .as_object_mut()
            .ok_or(Error::Invalid("service info object"))?;
        object.insert(
            "service_active".into(),
            serde_json::json!(self.service_active),
        );
        object.insert("order_limit".into(), serde_json::json!(ORDER_LIMIT));
        #[cfg(feature = "auto-strategy")]
        if let Some(signer) = &self.wvm_signer {
            object.insert(
                "wvm_prepared_signatures".into(),
                serde_json::json!({
                    "hits": signer.hits,
                    "ahead_hits": signer.ahead_hits,
                    "misses": signer.misses
                }),
            );
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        if self
            .btc5_pilot
            .as_ref()
            .is_some_and(|pilot| pilot.event_log.is_some())
        {
            object.insert("btc5_native_order_events".into(), serde_json::json!(true));
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        if self
            .btc5_pilot
            .as_ref()
            .is_some_and(btc5_pilot::Pilot::is_shadow)
        {
            object.insert("execution_mode".into(), serde_json::json!("shadow"));
        }
        Ok(info)
    }
    pub(super) fn cancel_known(&mut self, route: Transport<'_>, id: u64) -> Result<()> {
        self.lookup(route, id)?;
        let cancelable = self.read_order(id, |order| {
            Ok(!order.terminal()
                && pm_oms::apply(Some(order.state()), pm_oms::OrderEvent::CancelCommitted).is_ok())
        })?;
        if cancelable {
            self.cancel(route, id)?;
        }
        Ok(())
    }
    fn poll_one(
        &mut self,
        route: Transport<'_>,
        last: &mut u64,
        uid: u32,
        deferred: &mut BTreeMap<u64, Instant>,
    ) -> Result<()> {
        let cancel_all = self.account.runtime.as_ref().is_some_and(|r| r.cancel_all);
        let now = Instant::now();
        deferred.retain(|_, due| now < *due);
        let eligible = |o: &&crate::model::Order| {
            !o.unsigned
                && !o.verify_match
                && (!o.terminal() || (!cancel_all && o.core().risk().needs_reconcile()))
                && !deferred.contains_key(&o.input.id)
        };
        let next = self
            .account
            .execution
            .orders()
            .range((std::ops::Bound::Excluded(*last), std::ops::Bound::Unbounded))
            .map(|(_, o)| o)
            .find(eligible)
            .or_else(|| self.account.execution.orders().values().find(eligible))
            .map(|o| o.input.id);
        #[cfg(feature = "auto-strategy")]
        let next = {
            let cold = self
                .account
                .history
                .iter()
                .flat_map(|h| h.reconcile.iter().copied())
                .filter(|id| !cancel_all && !deferred.contains_key(id));
            let ids: Vec<_> = next.into_iter().chain(cold).collect();
            ids.iter()
                .copied()
                .filter(|id| *id > *last)
                .min()
                .or_else(|| ids.into_iter().min())
        };
        if let Some(id) = next {
            *last = id;
            #[cfg(feature = "auto-strategy")]
            let asynchronous = !cancel_all
                && self.wvm_transport.is_some()
                && self.account.execution.orders().contains_key(&id);
            #[cfg(not(feature = "auto-strategy"))]
            let asynchronous = false;
            if cancel_all {
                self.cancel_known(route, id)?;
            } else if asynchronous {
                #[cfg(feature = "auto-strategy")]
                self.poll_wvm_order(id)?;
            } else {
                self.lookup(route, id)?;
            }
            // Repeating a read of an unresolved cancellation must not monopolize
            // the BTC5 feed owner. Never release the hold or delay other orders.
            #[cfg(all(unix, feature = "auto-strategy"))]
            if self.btc5_pilot.is_some()
                && self.read_order(id, |order| Ok(defer_btc5_lookup(order.state())))?
            {
                if let Some(due) = Instant::now().checked_add(Duration::from_secs(1)) {
                    deferred.insert(id, due);
                }
            } else {
                deferred.remove(&id);
            }
        }
        if cancel_all
            && self
                .account
                .execution
                .orders()
                .values()
                .all(|o| o.terminal())
        {
            self.runtime_control(
                Action::CancelAllFinished,
                uid,
                "cancel-all-finished",
                "all known orders terminal; execution accounting may remain pending",
            )?;
        }
        Ok(())
    }
    fn handle(
        &mut self,
        mode: &Mode,
        route: Transport<'_>,
        work: &Work,
        maintenance_fresh: bool,
        recovered: bool,
    ) -> Result<(Response, bool)> {
        let request = &work.request;
        let error = |code| Ok((Response::error(&request.request_id, code), false));
        if mode.read_only() && !matches!(request.action, Command::Info) {
            return error("pilot-check-read-only");
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        if self.btc5_pilot.is_some()
            && !matches!(request.action, Command::Info | Command::CancelAll)
        {
            return error("fixed-pilot-only-info-or-cancel-all");
        }
        if Instant::now() >= work.deadline {
            return error("request-expired");
        }
        if work.reply.is_closed() {
            return error("client-disconnected-before-execution");
        }
        let state = self
            .account
            .runtime
            .as_ref()
            .ok_or(Error::Invalid("service state"))?;
        if !matches!(
            request.action,
            Command::Info | Command::RedeemRequests | Command::AutoParameters
        ) && request.session != state.session
        {
            return error("stale-session");
        }
        #[cfg(feature = "auto-strategy")]
        let wvm_read = self.wvm_transport.is_some() && matches!(request.action, Command::Info);
        #[cfg(not(feature = "auto-strategy"))]
        let wvm_read = false;
        if !wvm_read {
            self.tick_order_account()?;
        }
        let state = self
            .account
            .runtime
            .as_ref()
            .ok_or(Error::Invalid("service state"))?;
        let mut shutdown = false;
        match &request.action {
            Command::AutoParameters => {
                #[cfg(feature = "auto-strategy")]
                {
                    let Some(strategy) = &self.account.automation else {
                        return error("strategy-not-bound");
                    };
                    return Ok((
                        Response::success(
                            &request.request_id,
                            strategy.effective_parameters().view()?,
                        ),
                        false,
                    ));
                }
                #[cfg(not(feature = "auto-strategy"))]
                return error("auto-strategy-feature-required");
            }
            Command::AutoConfigure { expected, document } => {
                #[cfg(feature = "auto-strategy")]
                {
                    use crate::{
                        automation::{Event, Input},
                        strategy_runtime::parameters,
                    };
                    let Some(strategy) = &self.account.automation else {
                        return error("strategy-not-bound");
                    };
                    let parsed = parameters::fingerprint(expected).and_then(|hash| {
                        parameters::Document::parse(document.as_bytes()).map(|d| (hash, d))
                    });
                    let Ok((expected, document)) = parsed else {
                        return error("invalid-parameters");
                    };
                    let event = Event {
                        sequence: strategy
                            .sequence
                            .checked_add(1)
                            .ok_or(Error::Invalid("automation sequence exhaustion"))?,
                        at_ms: crate::strategy_runtime::clock::Clock::new(0)?.now()?,
                        input: Input::Parameters {
                            expected,
                            document: Box::new(document),
                            session: request.session,
                            uid: work.uid,
                            request_id: request.request_id.clone(),
                        },
                    };
                    if self.account.plan_automation(event.clone()).is_err() {
                        return error("parameter-update-rejected");
                    }
                    self.record_automation(event)?;
                    return Ok((
                        Response::success(
                            &request.request_id,
                            self.account
                                .automation
                                .as_ref()
                                .ok_or(Error::Invalid("automation not bound"))?
                                .effective_parameters()
                                .view()?,
                        ),
                        false,
                    ));
                }
                #[cfg(not(feature = "auto-strategy"))]
                {
                    let _ = (expected, document);
                    return error("auto-strategy-feature-required");
                }
            }
            Command::RedeemRequests => {
                #[cfg(feature = "auto-strategy")]
                return Ok((
                    Response::success(
                        &request.request_id,
                        self.account.redemption_exports(transport::timestamp()?),
                    ),
                    false,
                ));
                #[cfg(not(feature = "auto-strategy"))]
                return error("auto-strategy-feature-required");
            }
            Command::RedeemResult {
                redemption,
                transaction,
                approval,
            } => {
                #[cfg(feature = "auto-strategy")]
                {
                    let decode =
                        |s: &str| -> Option<[u8; 32]> { hex::decode(s).ok()?.try_into().ok() };
                    let pair =
                        decode(redemption).zip(transaction.strip_prefix("0x").and_then(decode));
                    let Some((key, transaction)) = pair else {
                        return error("invalid-redemption-result");
                    };
                    if !self.redemption_result(key, transaction, work.uid, approval)? {
                        return error("redemption-result-rejected");
                    }
                }
                #[cfg(not(feature = "auto-strategy"))]
                {
                    let _ = (redemption, transaction, approval);
                    return error("auto-strategy-feature-required");
                }
            }
            Command::PairedParameters | Command::PairedConfigure { .. } => {
                return error("paired-only-command");
            }
            Command::PaperResolve { .. } => return error("paper-only-command"),
            Command::Info => {}
            Command::Pause { reason } => {
                self.runtime_control(Action::Pause, work.uid, &request.request_id, reason)?
            }
            Command::Resume { approval } => {
                if !recovered {
                    return error("strategy-recovery-pending");
                }
                if state.cancel_all {
                    return error("cancel-all-pending");
                }
                self.runtime_control(Action::Resume, work.uid, &request.request_id, approval)?;
            }
            Command::ResumeBalances {
                approval,
                instrument,
            } => {
                let instrument = match instrument
                    .as_ref()
                    .map(|s| pm_types::InstrumentId::from_decimal_str(s))
                    .transpose()
                {
                    Ok(id) => id.unwrap_or(self.account.primary.id),
                    Err(_) => return error("invalid-instrument"),
                };
                let event = BalanceEvent::Resume {
                    at: transport::timestamp()?,
                    approval: approval.clone(),
                };
                if self
                    .account
                    .plan_balances_for(instrument, event.clone())
                    .is_err()
                {
                    return error("balance-resume-not-ready");
                }
                self.record_balances_for(instrument, event)?;
            }
            Command::Shutdown { reason } => {
                self.runtime_control(Action::Shutdown, work.uid, &request.request_id, reason)?;
                shutdown = true;
            }
            Command::CancelAll => self.runtime_control(
                Action::CancelAll,
                work.uid,
                &request.request_id,
                "operator requested cancel-all",
            )?,
            Command::Cancel { id } => {
                #[cfg(feature = "auto-strategy")]
                if self.account.automation.is_some() {
                    return error("strategy-managed-orders-use-pause-or-cancel-all");
                }
                if !self.account.execution.orders().contains_key(id) {
                    return error("unknown-order");
                }
                self.cancel_known(route, *id)?;
            }
            Command::Place { input } => {
                #[cfg(feature = "auto-strategy")]
                if self.account.automation.is_some() {
                    return error("strategy-owns-new-placements");
                }
                if state.paused || state.cancel_all {
                    return error("runtime-paused");
                }
                if !maintenance_fresh {
                    return error("maintenance-scan-stale");
                }
                if self.account.execution.orders().len() >= ORDER_LIMIT {
                    return error("order-limit");
                }
                if route.placement_gate().is_err() {
                    return error("production-placement-held");
                }
                let input: Input = match serde_json::from_value(input.clone()) {
                    Ok(i) => i,
                    Err(_) => return error("invalid-order"),
                };
                if self.account.execution.orders().contains_key(&input.id) {
                    return error("duplicate-intent");
                }
                if self.placement_hold
                    || self.account.alarm
                    || self.account.financial_pending()
                    || self
                        .account
                        .execution
                        .orders()
                        .values()
                        .any(|o| o.state() == pm_oms::OrderState::UnknownHeld)
                {
                    return error("account-placement-held");
                }
                // Pure validation rejects ordinary bad input without touching the writer.
                if self.account.reserve(&input).is_err() {
                    return error("order-risk-or-policy-rejected");
                }
                self.place(route, input)?;
            }
        }
        Ok((
            Response::success(&request.request_id, self.service_info()?),
            shutdown,
        ))
    }
}

#[cfg(all(unix, feature = "auto-strategy"))]
fn defer_btc5_lookup(state: pm_oms::OrderState) -> bool {
    use pm_oms::OrderState::{CancelInFlight, CancelUnknown, Unknown, UnknownHeld};
    matches!(
        state,
        CancelInFlight | CancelUnknown | Unknown | UnknownHeld
    )
}

#[cfg(all(test, unix, feature = "auto-strategy"))]
#[test]
fn btc5_lookup_backoff_is_limited_to_unknown_outcomes() {
    use pm_oms::OrderState::*;
    assert!([CancelInFlight, CancelUnknown, Unknown, UnknownHeld]
        .into_iter()
        .all(defer_btc5_lookup));
    assert!([
        Ack,
        Live,
        PartiallyFilled,
        Matched,
        Canceled,
        Released,
        Rejected
    ]
    .into_iter()
    .all(|s| !defer_btc5_lookup(s)));
}

#[cfg(feature = "auto-strategy")]
fn handle_feed_result<T: Default>(
    result: Result<T>,
    engine: &mut Engine,
    feed: &mut Option<automation_service::Feed>,
    uid: u32,
    mode: &Mode,
) -> Result<T> {
    #[cfg(not(unix))]
    let _ = (engine, feed, uid, mode);
    #[cfg(unix)]
    if mode.pilot_run()
        && result
            .as_ref()
            .err()
            .is_some_and(crate::strategy_runtime::clock::is_local_clock_fault)
    {
        let mut pilot = engine
            .btc5_pilot
            .take()
            .ok_or(Error::Invalid("BTC5 pilot owner missing"))?;
        *feed = None;
        pilot.start_drain(
            engine,
            uid,
            "btc5-pilot-local-clock-fault",
            Some("BTC5 pilot stopped after local clock failure"),
        )?;
        engine.btc5_pilot = Some(pilot);
        return Ok(T::default());
    }
    result
}

fn receive_with_wakeup(
    requests: &std::sync::mpsc::Receiver<Work>,
    wait: Duration,
) -> std::result::Result<Work, RecvTimeoutError> {
    use std::sync::mpsc::TryRecvError;
    match requests.try_recv() {
        Ok(work) => return Ok(work),
        Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
        Err(TryRecvError::Empty) => {}
    }
    // A producer that publishes before this call leaves an unpark token.
    std::thread::park_timeout(wait);
    requests.try_recv().map_err(|error| match error {
        TryRecvError::Empty => RecvTimeoutError::Timeout,
        TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
    })
}

#[cfg(feature = "auto-strategy")]
fn current_cancel_all(account: &Account, work: &Work) -> bool {
    matches!(work.request.action, Command::CancelAll)
        && account
            .runtime
            .as_ref()
            .is_some_and(|state| state.session == work.request.session)
        && work.deadline > Instant::now()
        && !work.reply.is_closed()
}

fn reply_control(
    engine: &mut Engine,
    work: Work,
    mode: &Mode,
    route: Transport<'_>,
    maintenance: Option<&maintenance::Maintenance>,
    #[cfg(feature = "auto-strategy")] strategy_feed: Option<&automation_service::Feed>,
    #[cfg(feature = "market-stream")] book_feed: Option<&stream_service::Feed>,
) -> Result<bool> {
    #[cfg(feature = "auto-strategy")]
    let recovered = strategy_feed.is_none_or(|f| f.recovered());
    #[cfg(not(feature = "auto-strategy"))]
    let recovered = true;
    #[cfg(feature = "auto-strategy")]
    if current_cancel_all(&engine.account, &work) {
        if let Some(worker) = &engine.wvm_transport {
            worker.revoke();
        }
    }
    match engine.handle(
        mode,
        route,
        &work,
        maintenance.is_none_or(|m| m.fresh(&engine.account)),
        recovered,
    ) {
        Ok((mut response, shutdown)) => {
            if response.ok {
                #[cfg(feature = "market-stream")]
                if let Some(feed) = book_feed {
                    response
                        .data
                        .as_object_mut()
                        .ok_or(Error::Invalid("service response"))?
                        .insert("book_stream".into(), feed.view(&engine.account)?);
                }
                #[cfg(feature = "auto-strategy")]
                if let Some(feed) = strategy_feed {
                    response
                        .data
                        .as_object_mut()
                        .ok_or(Error::Invalid("service response"))?
                        .insert("strategy_stream".into(), feed.view(&engine.account)?);
                }
                response
                    .data
                    .as_object_mut()
                    .ok_or(Error::Invalid("service response"))?
                    .insert(
                        "maintenance".into(),
                        maintenance.map_or(serde_json::json!({"enabled":false}), |m| {
                            m.view(&engine.account)
                        }),
                    );
            }
            let _ = work.reply.send(response);
            Ok(shutdown)
        }
        Err(e) => {
            let _ = work.reply.send(Response::error(
                &work.request.request_id,
                "engine-failed-restart-paused",
            ));
            Err(e)
        }
    }
}

pub(super) fn serve(mut engine: Engine, path: &Path, mode: Mode) -> Result<String> {
    require(
        engine.account.opening.version >= 2
            && engine.account.execution.orders().len() <= ORDER_LIMIT,
        "runtime requires format 2-6 and at most 512 orders",
    )?;
    let config: Config = serde_json::from_slice(&read_input(path)?)?;
    #[cfg(feature = "auto-strategy")]
    require(
        engine.account.automation.is_some() == config.strategy_sources.is_some()
            && (config.strategy_sources.is_none()
                || (config.book_feed.is_none()
                    && matches!(config.transport, Route::Clob { .. })
                    && config.maintenance.is_some())),
        "strategy service requires enrolled portfolio, CLOB, maintenance and strategy_sources",
    )?;
    #[cfg(feature = "market-stream")]
    require(
        engine.account.primary.book_feed.is_none() || config.book_feed.is_some(),
        "enrolled account requires book feed configuration",
    )?;
    require(
        !engine
            .account
            .runtime
            .as_ref()
            .is_some_and(|r| r.maintenance)
            || config.maintenance.is_some(),
        "enrolled account requires maintenance configuration",
    )?;
    require(
        config.version == 1 && (100..=60_000).contains(&config.poll_ms),
        "runtime configuration",
    )?;
    let base = path.parent().unwrap_or(Path::new("."));
    let client = match &config.transport {
        Route::Clob { config } => {
            let client = transport::client(&base.join(config))?;
            #[cfg(all(unix, feature = "auto-strategy"))]
            let client = if mode.wvm_dispatch() {
                client.with_persistent_transport()?
            } else {
                client
            };
            Some(std::sync::Arc::new(client))
        }
        _ => None,
    };
    #[cfg(all(unix, feature = "auto-strategy"))]
    let mut match_verifier = match &config.transport {
        Route::Clob { config } if matches!(mode, Mode::WvmPilot) => Some(
            match_verifier::Worker::start(transport::client(&base.join(config))?)?,
        ),
        _ => None,
    };
    let route = match &config.transport {
        Route::Mock { address } => Transport::Mock(network::address(address)?),
        Route::Clob { .. } => {
            Transport::Authenticated(client.as_ref().ok_or(Error::Invalid("runtime client"))?)
        }
    };
    route.validate(&engine.account.opening)?;
    #[cfg(feature = "auto-strategy")]
    let mut user_orders = None;
    #[cfg(all(unix, feature = "auto-strategy"))]
    if !matches!(mode, Mode::Standard) {
        let authenticated = client
            .as_ref()
            .ok_or(Error::Invalid("BTC5 pilot CLOB client"))?;
        let strategy = if matches!(mode, Mode::WvmPilot | Mode::WvmPilotCheck) {
            btc5_pilot::Strategy::Wvm
        } else {
            btc5_pilot::Strategy::DualMm
        };
        let now = transport::timestamp()?;
        let mut pilot = if let Mode::WvmShadow(profile) = &mode {
            let providers = &config
                .maintenance
                .as_ref()
                .ok_or(Error::Invalid("WVM shadow maintenance"))?
                .providers;
            require(
                providers.iter().all(|endpoint| {
                    endpoint
                        .strip_prefix("http://")
                        .and_then(|address| address.split('/').next())
                        .is_some_and(|address| network::address(address).is_ok())
                }),
                "WVM shadow requires two numeric loopback RPC endpoints",
            )?;
            btc5_pilot::Pilot::arm_shadow(&engine.account, authenticated, profile, now)?
        } else {
            btc5_pilot::Pilot::arm(
                &engine.account,
                authenticated,
                strategy,
                mode.pilot_run(),
                now,
            )?
        };
        if pilot.needs_opening_checks() {
            let region = pm_venue::polymarket_api_region()?;
            authenticated.require_opening_enabled(transport::timestamp()?)?;
            eprintln!(
                "WVM opening checks passed {}",
                serde_json::to_string(&region)?
            );
        }
        if mode.pilot_run() {
            pilot.window_stop = btc5_pilot::window_stop::WindowStop::listen()?;
            pilot.event_log = Some(btc5_event_log::Log::start(pilot.is_shadow())?);
        }
        if mode.wvm_dispatch() {
            if matches!(mode, Mode::WvmPilot) {
                user_orders = Some(pm_feeds::UserOrderStream::start(
                    zeroize::Zeroizing::new(authenticated.credentials().user_stream_subscription()),
                    std::thread::current(),
                )?);
            }
            engine.wvm_transport = Some(wvm_transport::Worker::start(
                authenticated.clone(),
                std::thread::current(),
            )?);
            engine.wvm_auditor = Some(crate::automation::wvm_plan::Auditor::start()?);
            engine.wvm_wal = Some(wvm_wal::Worker::start(std::thread::current())?);
            engine.wvm_signer = Some(crate::identity::OrderSigner::start(
                engine.account.identity,
                authenticated.credentials().owner().to_owned(),
            )?);
        }
        if pilot.live_wvm() && mode.pilot_run() {
            for order in engine.account.execution.orders_mut() {
                order.verify_match = order.last_match_seq.is_some() && !order.terminal();
            }
        }
        engine.btc5_pilot = Some(pilot);
    }
    #[cfg(not(all(unix, feature = "auto-strategy")))]
    let _ = mode;
    engine.stop.check()?;
    let socket = base.join(config.socket);
    let socket_parent = socket
        .parent()
        .ok_or(Error::Invalid("control socket parent"))?
        .canonicalize()?;
    // Journal inventory is deliberately strict. A crash must not leave a socket
    // inside it that prevents the next KnownOnDisk recovery.
    require(
        !socket_parent.starts_with(engine.directory.canonicalize()?),
        "control socket must be outside journal directory",
    )?;
    #[cfg(all(unix, feature = "auto-strategy"))]
    let wake =
        (mode.wvm_dispatch() || matches!(mode, Mode::WvmPilotCheck)).then(std::thread::current);
    #[cfg(not(all(unix, feature = "auto-strategy")))]
    let wake: Option<std::thread::Thread> = None;
    let (_server, requests, uid) = if wake.is_some() {
        control_socket::start_notifying(&socket, wake.clone())?
    } else {
        control_socket::start(&socket)?
    };
    engine.runtime_control(
        Action::Start,
        uid,
        "service-start",
        "service startup requires explicit resume",
    )?;
    engine.service_active = true;
    #[cfg(feature = "auto-strategy")]
    let resolution_providers = config.maintenance.as_ref().map(|c| c.providers.clone());
    #[cfg(feature = "auto-strategy")]
    let mut strategy_feed = config
        .strategy_sources
        .map(|config| {
            automation_service::Feed::new(
                &mut engine,
                config,
                base,
                uid,
                resolution_providers,
                wake.clone(),
            )
        })
        .transpose()?;
    #[cfg(feature = "market-stream")]
    let mut book_feed = config
        .book_feed
        .map(|config| stream_service::Feed::new(&mut engine, config))
        .transpose()?;
    let mut maintenance = config
        .maintenance
        .map(|config| {
            let client = std::sync::Arc::clone(
                client
                    .as_ref()
                    .ok_or(Error::Invalid("maintenance requires CLOB transport"))?,
            );
            maintenance::Maintenance::new(&mut engine, client, config)
        })
        .transpose()?;
    if maintenance.is_some() {
        engine.runtime_control(
            Action::EnableMaintenance,
            uid,
            "maintenance-enable",
            "continuous accounting requires maintenance on subsequent starts",
        )?;
    }
    {
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        writeln!(
            stdout,
            "{}",
            serde_json::json!({"event":"ready","runtime":engine.account.runtime})
        )?;
        stdout.flush()?;
    }
    let interval = Duration::from_millis(config.poll_ms);
    let mut poll = PollSchedule {
        due: Instant::now(),
        owed: false,
    };
    let mut last = 0;
    let mut deferred = BTreeMap::new();
    #[cfg(feature = "auto-strategy")]
    let mut user_revision = 0;
    #[cfg(feature = "auto-strategy")]
    let mut hinted_orders = std::collections::BTreeSet::new();
    #[cfg(feature = "auto-strategy")]
    let mut ahead = wvm_wal::MarketLookahead::default();
    let mut queued_control: Option<Work> = None;
    loop {
        engine.stop.check()?;
        #[cfg(feature = "auto-strategy")]
        if engine.wvm_wal_pending() {
            if engine.complete_wvm_wal(ahead.count)? {
                ahead = Default::default();
            } else {
                // Only prepare future quotes while the account writer is fenced.
                // A preview never cancels the order whose POST is waiting on this sync.
                let progressed = if !ahead.failed {
                    let result = strategy_feed
                        .as_ref()
                        .map_or(Ok(false), |feed| ahead.advance(&engine, feed));
                    match result {
                        Ok(value) => value,
                        Err(error) => {
                            eprintln!("WVM WAL quote preview unavailable: {error:?}");
                            ahead.failed = true;
                            false
                        }
                    }
                } else {
                    false
                };
                let wait = if progressed {
                    Duration::ZERO
                } else {
                    Duration::from_millis(20)
                };
                if queued_control.is_some() {
                    std::thread::park_timeout(wait);
                } else {
                    match receive_with_wakeup(&requests, wait) {
                        Ok(work) if matches!(work.request.action, Command::Info) => {
                            reply_control(
                                &mut engine,
                                work,
                                &mode,
                                route,
                                maintenance.as_ref(),
                                #[cfg(feature = "auto-strategy")]
                                strategy_feed.as_ref(),
                                #[cfg(feature = "market-stream")]
                                book_feed.as_ref(),
                            )?;
                        }
                        Ok(work) => {
                            if current_cancel_all(&engine.account, &work) {
                                engine.revoke_pending_place()?;
                            }
                            queued_control = Some(work);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            return Err(Error::Invalid("control listener stopped"))
                        }
                    }
                }
                continue;
            }
        }
        #[cfg(feature = "auto-strategy")]
        let mut transport_completed = engine.complete_wvm_transport()?;
        #[cfg(feature = "auto-strategy")]
        if let Some(done) = transport_completed {
            poll.transport_finished(done, interval)?;
        }
        #[cfg(feature = "auto-strategy")]
        engine.history.check()?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        if let Some(worker) = &mut match_verifier {
            worker.advance(&mut engine)?;
        }
        #[cfg(feature = "auto-strategy")]
        if let Some(user_orders) = &user_orders {
            let (revision, updates, watermark) = user_orders.since(user_revision);
            user_revision = revision;
            engine.wvm_user_watermark = Some(watermark);
            for hint in updates {
                let orders = engine.account.execution.orders();
                hinted_orders.extend(
                    orders
                        .iter()
                        .filter(|(_, order)| {
                            !order.unsigned
                                && (!order.terminal() || order.core().risk().needs_reconcile())
                                && match hint {
                                    pm_feeds::UserOrderHint::Refresh => true,
                                    pm_feeds::UserOrderHint::Order(hash) => order.hash == hash,
                                }
                        })
                        .map(|(id, _)| *id),
                );
            }
        }
        if let Some(work) = maintenance.as_mut() {
            work.advance(&mut engine)?;
        }
        #[cfg(feature = "auto-strategy")]
        if engine.wvm_wal.is_some() {
            // Age account proofs before planning for the new market input.
            // The placement gate still rechecks if the wall second advances.
            engine.tick_order_account()?;
        }
        #[cfg(feature = "auto-strategy")]
        let strategy_input = {
            if let Some(worker) = &engine.wvm_transport {
                worker.recheck(&engine.account);
            }
            let result = strategy_feed
                .as_mut()
                .map_or(Ok(false), |feed| feed.advance(&mut engine));
            handle_feed_result(result, &mut engine, &mut strategy_feed, uid, &mode)?
        };
        #[cfg(not(feature = "auto-strategy"))]
        let strategy_input = false;
        #[cfg(feature = "market-stream")]
        let had_feed = match book_feed.as_mut() {
            Some(feed) => feed.advance(&mut engine)?,
            None => false,
        };
        #[cfg(not(feature = "market-stream"))]
        let had_feed = false;
        #[cfg(feature = "auto-strategy")]
        let idle_ms = if strategy_feed
            .as_ref()
            .is_some_and(automation_service::Feed::btc5_low_latency)
        {
            20
        } else {
            100
        };
        #[cfg(not(feature = "auto-strategy"))]
        let idle_ms = 100;
        #[cfg(feature = "auto-strategy")]
        let poll_wait = if engine.wvm_transport_pending() {
            Duration::from_millis(idle_ms)
        } else {
            poll.due.saturating_duration_since(Instant::now())
        };
        #[cfg(not(feature = "auto-strategy"))]
        let poll_wait = poll.due.saturating_duration_since(Instant::now());
        #[cfg(feature = "auto-strategy")]
        let poll_wait = if transport_completed.is_some() || engine.wvm_replan {
            Duration::ZERO
        } else {
            poll_wait
        };
        let wait = poll_wait.min(Duration::from_millis(if had_feed || strategy_input {
            0
        } else {
            idle_ms
        }));
        let control = if let Some(work) = queued_control.take() {
            Ok(work)
        } else if wake.is_some() {
            receive_with_wakeup(&requests, wait)
        } else {
            requests.recv_timeout(wait)
        };
        match control {
            Ok(work) => {
                if reply_control(
                    &mut engine,
                    work,
                    &mode,
                    route,
                    maintenance.as_ref(),
                    #[cfg(feature = "auto-strategy")]
                    strategy_feed.as_ref(),
                    #[cfg(feature = "market-stream")]
                    book_feed.as_ref(),
                )? {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Error::Invalid("control listener stopped"));
            }
        }
        #[cfg(feature = "auto-strategy")]
        if engine.wvm_transport_pending() {
            let Some(done) = engine.complete_wvm_transport()? else {
                continue;
            };
            // A response can arrive while the owner ingests depth. Apply it
            // before selecting the next action in this same turn.
            transport_completed = Some(done);
            poll.transport_finished(done, interval)?;
        }
        #[cfg(feature = "auto-strategy")]
        if !engine
            .account
            .runtime
            .as_ref()
            .is_some_and(|state| state.cancel_all)
            && !strategy_feed
                .as_ref()
                .map(|feed| feed.cancellation_queued(&engine.account))
                .transpose()?
                .unwrap_or(false)
        {
            if let Some(id) = hinted_orders.pop_first() {
                if engine
                    .account
                    .execution
                    .orders()
                    .get(&id)
                    .is_some_and(|o| !o.verify_match)
                {
                    engine.poll_wvm_order(id)?;
                    if engine.wvm_transport_pending() {
                        continue;
                    }
                }
            }
        }
        #[cfg(feature = "auto-strategy")]
        let poll_due = Instant::now() >= poll.due;
        #[cfg(feature = "auto-strategy")]
        let ready_place = mode.wvm_dispatch()
            && (transport_completed.is_some() || (poll_due && !poll.owed))
            && !engine.placement_hold
            && maintenance
                .as_ref()
                .is_some_and(|m| m.fresh(&engine.account))
            && strategy_feed
                .as_ref()
                .is_some_and(|f| f.ready_wvm_place(&engine.account));
        #[cfg(feature = "auto-strategy")]
        let prefer_place = ready_place && engine.account.automation_cancellation()?.is_none();
        #[cfg(not(feature = "auto-strategy"))]
        let prefer_place = false;
        if poll.take_turn(Instant::now(), prefer_place) {
            engine.stop.check()?;
            #[cfg(feature = "auto-strategy")]
            let recovering = match strategy_feed.as_mut() {
                Some(feed) => feed.recover_one(&mut engine, route)?,
                None => false,
            };
            #[cfg(not(feature = "auto-strategy"))]
            let recovering = false;
            #[cfg(feature = "auto-strategy")]
            let queued_cancel = strategy_feed
                .as_ref()
                .map(|feed| feed.cancellation_queued(&engine.account))
                .transpose()?
                .unwrap_or(false);
            #[cfg(not(feature = "auto-strategy"))]
            let queued_cancel = false;
            if !recovering && !queued_cancel {
                engine.poll_one(route, &mut last, uid, &mut deferred)?;
            }
            poll.advance(interval)?;
            #[cfg(feature = "auto-strategy")]
            if engine.wvm_transport_pending() {
                continue;
            }
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        if let Some(mut pilot) = engine.btc5_pilot.take() {
            let ready = strategy_feed
                .as_ref()
                .is_some_and(automation_service::Feed::recovered)
                && maintenance
                    .as_ref()
                    .is_some_and(|m| m.fresh(&engine.account));
            if mode.pilot_check() {
                if pilot.check_readiness(&engine, ready)? {
                    let timestamp = engine
                        .time_lease
                        .as_ref()
                        .ok_or(Error::Invalid("BTC5 pilot check venue clock"))?
                        .timestamp()?;
                    client
                        .as_ref()
                        .ok_or(Error::Invalid("BTC5 pilot CLOB client"))?
                        .require_opening_enabled(timestamp)?;
                    clob_test::check_empty_venue(route, timestamp)?;
                    if matches!(mode, Mode::WvmPilotCheck) {
                        engine.runtime_control(
                            Action::Shutdown,
                            uid,
                            btc5_pilot::WVM_CHECK_COMPLETE,
                            btc5_pilot::WVM_CHECK_COMPLETE,
                        )?;
                    }
                    return Ok(
                        serde_json::json!({"event":"btc5-pilot-readiness","passed":true})
                            .to_string(),
                    );
                }
            } else if mode.pilot_run()
                && pilot.advance(
                    &mut engine,
                    client
                        .as_ref()
                        .ok_or(Error::Invalid("BTC5 pilot CLOB client"))?,
                    uid,
                    ready,
                )?
            {
                break;
            }
            engine.btc5_pilot = Some(pilot);
        }
        #[cfg(feature = "auto-strategy")]
        if let Some(feed) = strategy_feed.as_mut().filter(|_| !mode.read_only()) {
            let fresh = maintenance
                .as_ref()
                .is_some_and(|m| m.fresh(&engine.account));
            let replan = engine.wvm_replan;
            if replan {
                let now = crate::strategy_runtime::clock::Clock::new(0)?.now()?;
                engine.automation_event(now, crate::automation::Input::Clock)?;
                engine.wvm_replan = false;
            }
            let result = feed.dispatch(
                &mut engine,
                route,
                fresh,
                strategy_input || replan,
                ready_place,
            );
            handle_feed_result(result, &mut engine, &mut strategy_feed, uid, &mode)?;
        }
    }
    #[cfg(all(unix, feature = "auto-strategy"))]
    engine.finish_wvm_audits()?;
    #[cfg(all(unix, feature = "auto-strategy"))]
    if matches!(mode, Mode::WvmPilot) {
        match super::live_checkpoint::publish(&mut engine) {
            Err(error @ (Error::Journal(_) | Error::Segments(_) | Error::Open(_))) => {
                return Err(error)
            }
            Err(error) => eprintln!("live recovery checkpoint unavailable: {error}"),
            Ok(()) => (),
        }
    }
    engine.account.summary(engine.placement_hold)
}
