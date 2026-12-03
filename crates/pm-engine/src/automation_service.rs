//! Continuous authenticated owner; readers publish facts, never orders or money.
//! See docs/AUTOMATION_SERVICE.md for lifecycle and bounded blocking behavior.
use super::*;
use crate::{
    automation::{
        streams::{Input as StreamInput, Sources},
        Input as Source,
    },
    strategy_runtime::{
        clock::Clock,
        config::Leg,
        source_binding::{Bindings, Link, PairedBinding},
        stream_credentials::credentials,
    },
};
use pm_feeds::{MarketStream, ReferenceConfig, ReferenceStream, StreamConfig};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[path = "automation_bootstrap.rs"]
mod bootstrap;
pub(super) use bootstrap::initialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Market {
    market: u64,
    source: StreamConfig,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    version: u8,
    reference: ReferenceConfig,
    credentials_file: String,
    markets: Vec<Market>,
    #[serde(default)]
    cycle: Option<crate::strategy_runtime::cycle_source::CycleConfig>,
}
pub(super) struct Feed {
    reference: ReferenceStream,
    books: Vec<MarketStream>,
    clock: Clock,
    resets: Vec<Option<u64>>,
    recovery: BTreeSet<u64>,
    last_dispatch: Instant,
    dispatch_reason: &'static str,
    cycle: Option<CycleFeed>,
}
struct CycleFeed {
    config: crate::strategy_runtime::cycle_source::CycleConfig,
    worker: crate::strategy_runtime::lifecycle_worker::Worker,
    last: Instant,
    last_clock: Instant,
    cursor: usize,
    resolution_cursor: usize,
}
fn sources(account: &Account) -> Result<&Sources> {
    account
        .automation
        .as_ref()
        .and_then(|s| s.sources.as_ref())
        .ok_or(Error::Invalid("automation stream state"))
}
fn millis(duration: Duration) -> Result<u64> {
    u64::try_from(duration.as_millis()).map_err(|_| Error::Invalid("automation duration"))
}
impl Feed {
    pub(super) fn new(engine: &mut Engine, config: Config, base: &Path, uid: u32) -> Result<Self> {
        require(
            config.version == 1
                && (if config.cycle.is_some() {
                    config.markets.is_empty()
                } else {
                    !config.markets.is_empty()
                })
                && config.markets.len() <= 8
                && !config.credentials_file.is_empty()
                && config.credentials_file.len() <= 4096,
            "automation stream configuration",
        )?;
        let clock = Clock::new(0)?;
        require(
            config.cycle.is_some()
                || engine
                    .account
                    .automation
                    .as_ref()
                    .is_none_or(|s| s.cycle.is_none()),
            "automation cycle sources required",
        )?;
        let cycle = if let Some(c) = config.cycle {
            let policy = c.policy(&config.reference)?;
            engine.automation_event(
                clock.now()?,
                Source::Cycle {
                    source: Box::new(crate::automation::cycle::Input::Start {
                        policy: policy.clone(),
                    }),
                },
            )?;
            engine.refresh_clock(true)?;
            Some(CycleFeed {
                worker: crate::strategy_runtime::lifecycle_worker::Worker::new(
                    &policy,
                    c.lifecycle_proxy.as_deref(),
                )?,
                config: c,
                last: Instant::now(),
                last_clock: Instant::now(),
                cursor: 0,
                resolution_cursor: 0,
            })
        } else {
            None
        };
        let state = engine
            .account
            .automation
            .as_ref()
            .ok_or(Error::Invalid("automation enrollment"))?;
        let mut bindings = Bindings {
            version: 1,
            reference_provider: config.reference.binding()?,
            symbols: config.reference.symbols.clone(),
            books: Vec::new(),
        };
        let mut readers = Vec::new();
        for m in &config.markets {
            let market = state
                .config
                .markets
                .iter()
                .find(|v| v.id == m.market)
                .ok_or(Error::Invalid("automation stream market"))?;
            for leg in [Leg::Up, Leg::Down] {
                let token = market.token(leg)?;
                let mut book = m.source.binding(token)?;
                book.version = 2;
                bindings.books.push(PairedBinding {
                    market: m.market,
                    leg,
                    book,
                });
                readers.push((m.source.clone(), token));
            }
        }
        if cycle.is_some() {
            bindings.books = state.cycle_books()?;
        }
        bindings.check_mode(&state.config, cycle.is_some())?;
        let secrets = credentials(&base.join(config.credentials_file), uid)?;
        let session = engine
            .account
            .runtime
            .as_ref()
            .ok_or(Error::Invalid("automation runtime session"))?
            .session;
        engine.automation_event(
            clock.now()?,
            Source::Stream {
                source: Box::new(StreamInput::Start { session, bindings }),
            },
        )?;
        let reference = ReferenceStream::start(&config.reference, secrets)?;
        let books = readers
            .into_iter()
            .map(|(c, t)| MarketStream::start(&c, t))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut recovery: BTreeSet<_> = engine
            .account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| !o.unsigned && (!o.terminal() || o.core().risk().needs_reconcile()))
            .map(|(id, _)| *id)
            .collect();
        if let Some(history) = &engine.account.history {
            recovery.extend(&history.reconcile);
        }
        Ok(Self {
            reference,
            resets: vec![None; books.len().saturating_add(1)],
            books,
            clock,
            recovery,
            last_dispatch: Instant::now(),
            dispatch_reason: "startup-paused",
            cycle,
        })
    }
    fn advance_cycle(&mut self, engine: &mut Engine) -> Result<bool> {
        let Some(cycle) = &mut self.cycle else {
            return Ok(false);
        };
        let mut changed = false;
        if let Some(d) = cycle.worker.take()? {
            engine.automation_event(
                self.clock.now()?,
                Source::Cycle {
                    source: Box::new(crate::automation::cycle::Input::Reply {
                        reply: d.reply,
                        received_ms: d.received_ms,
                        age_ms: millis(d.received.elapsed())?,
                    }),
                },
            )?;
            changed = true;
        }
        if cycle.last_clock.elapsed() >= Duration::from_secs(10) {
            engine.refresh_clock(true)?;
            cycle.last_clock = Instant::now();
        }
        if !cycle.worker.pending && cycle.last.elapsed() >= Duration::from_secs(2) {
            let state = &engine
                .account
                .automation
                .as_ref()
                .and_then(|s| s.cycle.as_ref())
                .ok_or(Error::Invalid("automation cycle state"))?;
            let requests = state.requests(self.clock.now()?, cycle.resolution_cursor)?;
            let index = cycle
                .cursor
                .checked_rem(requests.len())
                .ok_or(Error::Invalid("automation discovery schedule"))?;
            let request = requests
                .get(index)
                .ok_or(Error::Invalid("automation discovery index"))?
                .clone();
            if matches!(request, pm_feeds::LifecycleRequest::Resolve { .. }) {
                cycle.resolution_cursor = cycle.resolution_cursor.wrapping_add(1);
            }
            cycle.worker.submit(request)?;
            cycle.cursor = index.saturating_add(1);
            cycle.last = Instant::now();
        }
        changed |= engine.request_redemption(transport::timestamp()?)?;
        let wanted = engine
            .account
            .automation
            .as_ref()
            .ok_or(Error::Invalid("automation state"))?
            .cycle_books()?;
        let old = sources(&engine.account)?.bindings.books.clone();
        if wanted != old {
            self.record(
                engine,
                StreamInput::Books {
                    books: wanted.clone(),
                },
            )?;
            let mut previous: Vec<_> = std::mem::take(&mut self.books)
                .into_iter()
                .map(Some)
                .collect();
            let mut resets = vec![self.resets.first().copied().flatten()];
            let config = &self
                .cycle
                .as_ref()
                .ok_or(Error::Invalid("automation cycle source"))?
                .config;
            for binding in wanted {
                if let Some(i) = old.iter().position(|b| *b == binding) {
                    self.books.push(
                        previous
                            .get_mut(i)
                            .and_then(Option::take)
                            .ok_or(Error::Invalid("automation reader ownership"))?,
                    );
                    resets.push(self.resets.get(i.saturating_add(1)).copied().flatten());
                } else {
                    self.books.push(MarketStream::start(
                        &config.source(binding.book.condition),
                        pm_types::InstrumentId::new(binding.book.instrument)?,
                    )?);
                    resets.push(None);
                }
            }
            self.resets = resets;
            // Unmatched workers are dropped after publishing the committed binding
            // order. No queued old-token frame can be assigned a new source index.
            drop(previous);
            changed = true;
        }
        Ok(changed)
    }
    pub(super) fn recovered(&self) -> bool {
        self.recovery.is_empty()
    }
    pub(super) fn recover_one(
        &mut self,
        engine: &mut Engine,
        route: Transport<'_>,
    ) -> Result<bool> {
        let Some(id) = self.recovery.first().copied() else {
            return Ok(false);
        };
        engine.lookup(route, id)?;
        self.recovery.remove(&id);
        Ok(true)
    }
    fn observed(&self) -> Result<Vec<Link>> {
        let s = self.reference.status()?;
        let mut links = vec![Link {
            generation: s.generation,
            online: s.online,
            fault: s.fault.map(str::to_owned),
        }];
        for reader in &self.books {
            let s = reader.status()?;
            links.push(Link {
                generation: s.generation,
                online: s.online,
                fault: s.fault,
            });
        }
        Ok(links)
    }
    fn record(&self, engine: &mut Engine, input: StreamInput) -> Result<()> {
        engine.automation_event(
            self.clock.now()?,
            Source::Stream {
                source: Box::new(input),
            },
        )
    }
    fn links(&self, engine: &mut Engine) -> Result<bool> {
        let observed = self.observed()?;
        let old = sources(&engine.account)?;
        if observed
            .iter()
            .enumerate()
            .any(|(i, v)| old.link(i).is_ok_and(|l| l != v))
        {
            self.record(engine, StreamInput::Links { links: observed })?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub(super) fn advance(&mut self, engine: &mut Engine) -> Result<bool> {
        let cycle_changed = self.advance_cycle(engine)?;
        let mut changed = self.links(engine)? || cycle_changed;
        if let Some(delivery) = self.reference.take()? {
            self.links(engine)?;
            self.record(
                engine,
                StreamInput::Reference {
                    generation: delivery.generation,
                    sequence: delivery.sequence,
                    received_ns: delivery.received_ns,
                    age_ms: millis(delivery.received.elapsed())?,
                    fact: delivery.fact,
                },
            )?;
            changed = true;
        }
        for (index, reader) in self.books.iter().enumerate() {
            if let Some(delivery) = reader.take()? {
                self.links(engine)?;
                self.record(
                    engine,
                    StreamInput::Market {
                        source: index.saturating_add(1),
                        age_ms: millis(delivery.received.elapsed())?,
                        event: delivery.event,
                    },
                )?;
                changed = true;
            }
        }
        self.links(engine)?;
        let state = sources(&engine.account)?;
        for (index, reset) in self.resets.iter_mut().enumerate() {
            let link = state.link(index)?;
            let fenced = if index == 0 {
                state.reference_fenced
            } else {
                state
                    .books
                    .get(index.saturating_sub(1))
                    .is_some_and(|b| b.fenced)
            };
            if link.online && fenced && *reset != Some(link.generation) {
                if index == 0 {
                    self.reference.resnapshot(link.generation)?;
                } else {
                    self.books
                        .get(index.saturating_sub(1))
                        .ok_or(Error::Invalid("automation reset index"))?
                        .resnapshot(link.generation)?;
                }
                *reset = Some(link.generation);
            }
        }
        Ok(changed)
    }
    pub(super) fn dispatch(
        &mut self,
        engine: &mut Engine,
        route: Transport<'_>,
        maintenance_fresh: bool,
    ) -> Result<()> {
        if self.last_dispatch.elapsed() < Duration::from_millis(100) {
            return Ok(());
        }
        self.last_dispatch = Instant::now();
        self.links(engine)?;
        if self.cycle.is_some() {
            engine.check_runtime_clock()?;
        }
        engine.tick_balances()?;
        engine.tick_authorizations()?;
        engine.release_automation_cost(self.clock.now()?)?;
        engine.automation_event(self.clock.now()?, Source::Clock)?;
        if engine
            .account
            .runtime
            .as_ref()
            .is_some_and(|r| r.cancel_all)
        {
            self.dispatch_reason = "cancel-all-job";
            return Ok(());
        }
        if !self.recovered() {
            self.dispatch_reason = "startup-recovery-pending";
            return Ok(());
        }
        let Some((id, cancel)) = engine.account.automation_action()? else {
            self.dispatch_reason = "no-eligible-action";
            return Ok(());
        };
        if cancel {
            engine.cancel(route, id)?;
            self.dispatch_reason = "cancellation-dispatched";
            return Ok(());
        }
        if !maintenance_fresh {
            self.dispatch_reason = "maintenance-scan-stale";
            return Ok(());
        }
        if route.placement_gate().is_err() {
            self.dispatch_reason = "production-placement-held";
            return Ok(());
        }
        if engine.placement_hold
            || engine.account.alarm
            || engine.account.financial_pending()
            || engine
                .account
                .execution
                .orders()
                .values()
                .any(|o| o.state() == pm_oms::OrderState::UnknownHeld)
        {
            self.dispatch_reason = "account-placement-held";
            return Ok(());
        }
        let input = engine
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("automation dispatch order"))?
            .input
            .clone();
        if engine.account.reserve(&input).is_err() {
            self.dispatch_reason = "account-risk-or-policy-held";
            return Ok(());
        }
        let source_state = sources(&engine.account)?;
        let expected = (0..self.books.len().saturating_add(1))
            .map(|i| source_state.link(i).cloned())
            .collect::<Result<Vec<_>>>()?;
        let gate = || {
            self.clock.now()?;
            let observed = self.observed()?;
            require(
                observed == expected && observed.iter().all(|l| l.online),
                "automation live links held",
            )
        };
        match engine.place_guarded(route, input, true, None, &gate) {
            Ok(()) => self.dispatch_reason = "placement-dispatched",
            // These checks precede every Prepared append. Everything else stops;
            // a journal/invariant error must never be treated as transient readiness.
            Err(Error::Invalid(
                "automation live links held"
                | "automation dispatch held"
                | "automation dispatch stale book"
                | "automation cycle metadata held"
                | "automation cycle clock held"
                | "automation cycle order held",
            )) => {
                self.dispatch_reason = "source-changed-before-prepared";
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }
    pub(super) fn view(&self, account: &Account) -> Result<serde_json::Value> {
        Ok(
            serde_json::json!({"enabled":true,"strategy_driven":true,"current_links":self.observed()?,
            "recorded_sources":sources(account)?.view()?,"startup_queries_remaining":self.recovery.len(),
            "dispatch_reason":self.dispatch_reason,"local_clock":self.clock.view(),
            "cycle":account.automation.as_ref().and_then(|s| s.cycle.as_ref()),
            "production_qualified":false}),
        )
    }
}
