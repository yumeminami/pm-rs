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
use pm_feeds::{MarketStream, ReferenceConfig, ReferenceStream, ReferenceSymbol, StreamConfig};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[path = "automation_binance.rs"]
mod binance;
#[path = "automation_bootstrap.rs"]
mod bootstrap;
#[path = "automation_pair_post.rs"]
mod pair_post;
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
    reference: Option<ReferenceConfig>,
    credentials_file: Option<String>,
    markets: Vec<Market>,
    #[serde(default)]
    cycle: Option<crate::strategy_runtime::cycle_source::CycleConfig>,
}
pub(super) struct Feed {
    reference: ReferenceFeed,
    books: Vec<MarketStream>,
    clock: Clock,
    resets: Vec<Option<u64>>,
    recovery: BTreeSet<u64>,
    last_dispatch: Instant,
    last_pair_timing: Option<pair_post::PairTiming>,
    last_book_batch: Option<BookBatch>,
    dispatch_reason: &'static str,
    cycle: Option<CycleFeed>,
}
#[derive(Serialize)]
struct BookBatch {
    frames: usize,
    oldest_ms: u64,
    processing_ms: u64,
}
struct CycleFeed {
    config: crate::strategy_runtime::cycle_source::CycleConfig,
    worker: crate::strategy_runtime::lifecycle_worker::Worker,
    last: Instant,
    last_clock: Instant,
    cursor: usize,
    resolution_cursor: usize,
}
enum ReferenceFeed {
    Chainlink(ReferenceStream),
    Binance(binance::Reader),
}
impl Config {
    fn reference_identity(&self) -> Result<([u8; 32], Vec<ReferenceSymbol>)> {
        if self
            .cycle
            .as_ref()
            .is_some_and(|c| c.dual_mm_btc5.is_some())
        {
            require(
                self.reference.is_none() && self.credentials_file.is_none(),
                "BTC5 requires the Binance reference",
            )?;
            return Ok((
                crate::strategy_runtime::source_binding::binance_btc_provider(),
                vec![ReferenceSymbol::Btc],
            ));
        }
        let reference = self
            .reference
            .as_ref()
            .ok_or(Error::Invalid("automation reference configuration"))?;
        require(
            self.credentials_file
                .as_ref()
                .is_some_and(|s| !s.is_empty() && s.len() <= 4096),
            "automation reference credentials path",
        )?;
        Ok((reference.binding()?, reference.symbols.clone()))
    }
}
impl ReferenceFeed {
    fn observed(&self, now: u64) -> Result<Link> {
        Ok(match self {
            Self::Chainlink(reader) => {
                let s = reader.status()?;
                Link {
                    generation: s.generation,
                    online: s.online,
                    fault: s.fault.map(str::to_owned),
                }
            }
            Self::Binance(reader) => reader.link(now),
        })
    }
    fn take(&self) -> Result<Option<StreamInput>> {
        match self {
            Self::Chainlink(reader) => reader
                .take()?
                .map(|d| {
                    Ok(StreamInput::Reference {
                        generation: d.generation,
                        sequence: d.sequence,
                        received_ns: d.received_ns,
                        age_ms: millis(d.received.elapsed())?,
                        fact: d.fact,
                    })
                })
                .transpose(),
            Self::Binance(reader) => reader.take(),
        }
    }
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
    pub(super) fn btc5_low_latency(&self) -> bool {
        self.cycle
            .as_ref()
            .is_some_and(|c| c.config.dual_mm_btc5.is_some())
    }
    pub(super) fn new(engine: &mut Engine, config: Config, base: &Path, uid: u32) -> Result<Self> {
        require(
            config.version == 1
                && (if config.cycle.is_some() {
                    config.markets.is_empty()
                } else {
                    !config.markets.is_empty()
                })
                && config.markets.len() <= 8,
            "automation stream configuration",
        )?;
        let (reference_provider, symbols) = config.reference_identity()?;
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
            let policy = c.policy_for_symbols(&symbols)?;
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
            reference_provider,
            symbols,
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
        let reference = match (config.reference, config.credentials_file) {
            (Some(reference), Some(file)) => ReferenceFeed::Chainlink(ReferenceStream::start(
                &reference,
                credentials(&base.join(file), uid)?,
            )?),
            (None, None) => ReferenceFeed::Binance(binance::Reader::start()?),
            _ => return Err(Error::Invalid("automation reference configuration")),
        };
        let btc5 = cycle
            .as_ref()
            .is_some_and(|c| c.config.dual_mm_btc5.is_some());
        let start_book = if btc5 {
            MarketStream::start_btc5
        } else {
            MarketStream::start
        };
        let books = readers
            .into_iter()
            .map(|(c, t)| start_book(&c, t))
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
            last_pair_timing: None,
            last_book_batch: None,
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
            let start_book = if config.dual_mm_btc5.is_some() {
                MarketStream::start_btc5
            } else {
                MarketStream::start
            };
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
                    self.books.push(start_book(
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
        let mut links = vec![self.reference.observed(self.clock.now()?)?];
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
        if self.btc5_low_latency() {
            let started = Instant::now();
            let mut frames: Vec<_> = self.reference.take()?.into_iter().collect();
            let mut book_bytes: usize = 0;
            let mut drained = 0usize;
            let mut oldest_ms = 0;
            // Drain already-queued frames fairly across outcomes. This does not
            // wait for another event or skip intermediate book updates.
            'drain: for _ in 0..8 {
                let mut progressed = false;
                for (index, reader) in self.books.iter().enumerate() {
                    if drained == 32 {
                        break 'drain;
                    }
                    if let Some(delivery) = reader.take()? {
                        progressed = true;
                        drained = drained.saturating_add(1);
                        let age_ms = millis(delivery.received.elapsed())?;
                        oldest_ms = oldest_ms.max(age_ms);
                        let size = match &delivery.event {
                            pm_feeds::StreamEvent::Frame { text, .. } => text.len(),
                            _ => 0,
                        };
                        let input = StreamInput::Market {
                            source: index.saturating_add(1),
                            age_ms,
                            event: delivery.event,
                        };
                        // Bound the journal record even if all text bytes need
                        // JSON escaping. A large snapshot retains its own record.
                        const BATCH_BOOK_BYTES: usize = 96 * 1024;
                        if book_bytes.saturating_add(size) > BATCH_BOOK_BYTES && !frames.is_empty()
                        {
                            self.links(engine)?;
                            engine.automation_event(
                                self.clock.now()?,
                                Source::Btc5Frames {
                                    frames: std::mem::take(&mut frames),
                                },
                            )?;
                            book_bytes = 0;
                            changed = true;
                        }
                        if size > BATCH_BOOK_BYTES {
                            self.links(engine)?;
                            self.record(engine, input)?;
                            changed = true;
                        } else {
                            frames.push(input);
                            book_bytes = book_bytes.saturating_add(size);
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }
            if !frames.is_empty() {
                self.links(engine)?;
                engine.automation_event(self.clock.now()?, Source::Btc5Frames { frames })?;
                changed = true;
            }
            if drained > 0 {
                self.last_book_batch = Some(BookBatch {
                    frames: drained,
                    oldest_ms,
                    processing_ms: millis(started.elapsed())?,
                });
            }
        } else {
            if let Some(input) = self.reference.take()? {
                self.links(engine)?;
                self.record(engine, input)?;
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
                    if let ReferenceFeed::Chainlink(reader) = &self.reference {
                        reader.resnapshot(link.generation)?;
                    }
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
        input_event: bool,
    ) -> Result<()> {
        if self.last_dispatch.elapsed() < Duration::from_millis(100)
            && !(input_event && self.btc5_low_latency())
        {
            return Ok(());
        }
        self.last_dispatch = Instant::now();
        self.links(engine)?;
        // The BTC5 order paths record a qualified point before preparing an
        // order and check the same lease at the write. Avoid syncing a clock
        // record for every market-data wake when there is no order to send.
        if self.cycle.is_some() && !self.btc5_low_latency() {
            engine.check_runtime_clock()?;
        }
        engine.tick_balances()?;
        engine.tick_authorizations()?;
        engine.release_automation_cost(self.clock.now()?)?;
        if !(input_event && self.btc5_low_latency()) {
            engine.automation_event(self.clock.now()?, Source::Clock)?;
        }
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
        if engine.automatic_placement_route(route).is_err() {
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
        let result = if engine.account.is_btc5_pair_leg(id) {
            let Some(pair) = engine.account.btc5_pair_inputs(id)? else {
                self.dispatch_reason = "waiting-for-both-paired-orders";
                return Ok(());
            };
            engine.place_btc5_pair(route, pair, &gate).map(|timing| {
                self.last_pair_timing = Some(timing);
            })
        } else {
            engine.place_guarded(route, input, true, None, &gate)
        };
        match result {
            Ok(()) => self.dispatch_reason = "placement-dispatched",
            // These checks precede every Prepared append. Everything else stops;
            // a journal/invariant error must never be treated as transient readiness.
            Err(Error::Invalid(
                "automation live links held"
                | "automation dispatch held"
                | "automation dispatch stale book"
                | "BTC5 hedge changed before dispatch"
                | "BTC5 Maker crosses current book"
                | "BTC5 pilot placement held"
                | "BTC5 venue clock held"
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
            "dispatch_reason":self.dispatch_reason,"local_clock":self.clock.view(),"last_pair_timing":self.last_pair_timing,
            "last_book_batch":self.last_book_batch,
            "cycle":account.automation.as_ref().and_then(|s| s.cycle.as_ref()),
            "production_qualified":false}),
        )
    }
}
