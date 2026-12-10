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
#[cfg(unix)]
pub(super) use pair_post::PairStages;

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
    reference_proxy: Option<String>,
    markets: Vec<Market>,
    #[serde(default)]
    cycle: Option<crate::strategy_runtime::cycle_source::CycleConfig>,
    #[serde(default)]
    shared_btc5_books: bool,
    manager_book_socket: Option<std::path::PathBuf>,
}
pub(super) struct Feed {
    reference: ReferenceFeed,
    books: Vec<MarketStream>,
    retiring_books: Vec<MarketStream>,
    shared_btc5_books: bool,
    manager_book_socket: Option<std::path::PathBuf>,
    wake: Option<std::thread::Thread>,
    clock: Clock,
    resets: Vec<Option<u64>>,
    recovery: BTreeSet<u64>,
    last_dispatch: Instant,
    last_shadow_hold: Option<(u64, &'static str)>,
    last_pair_timing: Option<pair_post::PairTiming>,
    last_book_batch: Option<BookBatch>,
    dispatch_reason: &'static str,
    cycle: Option<CycleFeed>,
}
#[derive(Serialize)]
struct BookBatch {
    frames: usize,
    discarded_frames: usize,
    oldest_ms: u64,
    processing_ms: u64,
}
struct CycleFeed {
    config: crate::strategy_runtime::cycle_source::CycleConfig,
    worker: crate::strategy_runtime::lifecycle_worker::Worker,
    resolution_worker: Option<crate::strategy_runtime::lifecycle_worker::Worker>,
    last: Instant,
    last_resolution: Instant,
    last_clock: Instant,
    clock_worker: Option<(
        u64,
        std::thread::JoinHandle<pm_venue::Result<pm_venue::TimeRead>>,
    )>,
    cursor: usize,
    resolution_cursor: usize,
}
// The link vector starts with the reference followed by consecutive Up/Down pairs.
fn wvm_order_links_ready(expected: &[Link], observed: &[Link], leg_offset: usize) -> bool {
    let first = (leg_offset / 2) * 2;
    let Some(down) = first.checked_add(2) else {
        return false;
    };
    [0, down - 1, down].into_iter().all(|index| {
        expected
            .get(index)
            .zip(observed.get(index))
            .is_some_and(|(old, current)| current.online && current == old)
    })
}
enum ReferenceFeed {
    Chainlink(ReferenceStream),
    Binance(binance::Reader),
}
impl Config {
    fn reference_identity(&self, wvm: bool) -> Result<([u8; 32], Vec<ReferenceSymbol>)> {
        if self
            .cycle
            .as_ref()
            .is_some_and(|c| wvm || c.dual_mm_btc5.is_some())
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

fn obsolete_market_frame(input: &StreamInput, state: &Sources) -> bool {
    // Use the committed link, not the reader's concurrent live status. An
    // unknown source must still pass through normal journal validation.
    match input {
        StreamInput::Market {
            source,
            event: pm_feeds::StreamEvent::Frame { generation, .. },
            ..
        } if *source > 0 => state
            .link(*source)
            .is_ok_and(|link| !link.online || link.generation != *generation),
        StreamInput::MarketPair {
            first_source,
            event: pm_feeds::StreamEvent::Frame { generation, .. },
            ..
        }
        | StreamInput::MarketPairRecoverable {
            first_source,
            event: pm_feeds::StreamEvent::Frame { generation, .. },
            ..
        } if first_source
            .checked_add(1)
            .is_some_and(|second| state.check_market_pair(*first_source, second).is_ok()) =>
        {
            state
                .link(*first_source)
                .is_ok_and(|link| !link.online || link.generation != *generation)
        }
        _ => false,
    }
}

pub(super) fn compact_btc5_batch(
    account: &Account,
    mut frames: Vec<StreamInput>,
) -> Result<(Source, usize)> {
    let state = sources(account)?;
    let original = frames.len();
    frames.retain(|frame| !obsolete_market_frame(frame, state));
    let discarded = original.saturating_sub(frames.len());
    // A fully discarded batch still advances the same time/decision boundary.
    let input = if frames.is_empty() {
        Source::Clock
    } else {
        Source::Btc5Frames {
            frames: coalesce_price_changes(frames)?,
        }
    };
    Ok((input, discarded))
}

fn coalesce_price_changes(frames: Vec<StreamInput>) -> Result<Vec<StreamInput>> {
    let mut merged = Vec::with_capacity(frames.len());
    let mut input = frames.into_iter().peekable();
    while let Some(frame) = input.next() {
        let StreamInput::MarketPairRecoverable {
            first_source,
            mut age_ms,
            event,
        } = frame
        else {
            merged.push(frame);
            continue;
        };
        let mut continuation = Vec::new();
        while let Some(StreamInput::MarketPairRecoverable {
            first_source: next_source,
            event: next,
            ..
        }) = input.peek()
        {
            if *next_source != first_source
                || !continuation
                    .last()
                    .unwrap_or(&event)
                    .continues_price_change(next)
            {
                break;
            }
            let Some(StreamInput::MarketPairRecoverable {
                age_ms: next_age,
                event: next,
                ..
            }) = input.next()
            else {
                return Err(Error::Invalid("BTC5 price change continuation"));
            };
            continuation.push(next);
            age_ms = age_ms.max(next_age);
        }
        if continuation.is_empty() && !event.is_price_change() {
            merged.push(StreamInput::MarketPairRecoverable {
                first_source,
                age_ms,
                event,
            });
        } else {
            continuation.insert(0, event);
            merged.push(StreamInput::MarketPairChangeGroup {
                first_source,
                age_ms,
                frames: continuation,
            });
        }
    }
    Ok(merged)
}

#[cfg(test)]
#[test]
fn coalescing_keeps_generation_source_and_timestamp_boundaries() {
    let frame = |source, sequence, timestamp| {
        StreamInput::MarketPairRecoverable {
        first_source: source,
        age_ms: sequence,
        event: pm_feeds::StreamEvent::Frame {
            generation: 1,
            sequence,
            received_ns: 1_000_000,
            text: serde_json::json!({"event_type":"price_change","market":"0x1", "timestamp":timestamp}).to_string(),
        },
    }
    };
    let batch = vec![
        frame(1, 1, "10"),
        frame(1, 2, "10"),
        frame(1, 3, "11"),
        frame(3, 1, "11"),
        frame(1, 4, "11"),
    ];
    let merged = coalesce_price_changes(batch).unwrap();
    assert_eq!(merged.len(), 4);
    assert!(matches!(merged.as_slice(), [
        StreamInput::MarketPairChangeGroup { first_source:1, age_ms:2, frames },
        StreamInput::MarketPairChangeGroup { first_source:1, .. },
        StreamInput::MarketPairChangeGroup { first_source:3, .. },
        StreamInput::MarketPairChangeGroup { first_source:1, .. },
    ] if frames.len() == 2));
}
fn millis(duration: Duration) -> Result<u64> {
    u64::try_from(duration.as_millis()).map_err(|_| Error::Invalid("automation duration"))
}
impl Feed {
    pub(super) fn btc5_low_latency(&self) -> bool {
        matches!(self.reference, ReferenceFeed::Binance(_))
    }
    pub(super) fn new(
        engine: &mut Engine,
        config: Config,
        base: &Path,
        uid: u32,
        providers: Option<[String; 2]>,
        wake: Option<std::thread::Thread>,
    ) -> Result<Self> {
        let wvm = engine
            .account
            .automation
            .as_ref()
            .is_some_and(|s| s.config.wvm_btc5());
        require(
            config.version == 1
                && config.manager_book_socket.as_ref().is_none_or(|p| {
                    cfg!(unix) && wvm && config.shared_btc5_books && p.is_absolute()
                })
                && (!wvm || config.cycle.is_some())
                && (if config.cycle.is_some() {
                    config.markets.is_empty()
                } else {
                    !config.markets.is_empty()
                })
                && (!config.shared_btc5_books
                    || config
                        .cycle
                        .as_ref()
                        .is_some_and(|c| wvm || c.dual_mm_btc5.is_some()))
                && config.markets.len() <= 8,
            "automation stream configuration",
        )?;
        let (reference_provider, symbols) = config.reference_identity(wvm)?;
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
                    None,
                )?,
                resolution_worker: providers
                    .filter(|_| wvm || c.dual_mm_btc5.is_some())
                    .map(|providers| {
                        crate::strategy_runtime::lifecycle_worker::Worker::new(
                            &policy,
                            c.lifecycle_proxy.as_deref(),
                            Some(providers),
                        )
                    })
                    .transpose()?,
                config: c,
                last: Instant::now(),
                last_resolution: Instant::now(),
                last_clock: Instant::now(),
                clock_worker: None,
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
            (None, None) => ReferenceFeed::Binance(binance::Reader::start(
                wake.clone(),
                config.reference_proxy.as_deref(),
            )?),
            _ => return Err(Error::Invalid("automation reference configuration")),
        };
        let btc5 = matches!(reference, ReferenceFeed::Binance(_));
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
            retiring_books: Vec::new(),
            shared_btc5_books: config.shared_btc5_books,
            manager_book_socket: config.manager_book_socket,
            wake,
            clock,
            recovery,
            last_dispatch: Instant::now(),
            last_shadow_hold: None,
            last_pair_timing: None,
            last_book_batch: None,
            dispatch_reason: "startup-paused",
            cycle,
        })
    }
    fn advance_cycle(&mut self, engine: &mut Engine) -> Result<bool> {
        self.retiring_books.retain(|reader| !reader.stopped());
        let btc5 = self.btc5_low_latency();
        let Some(cycle) = &mut self.cycle else {
            return Ok(false);
        };
        let mut changed = false;
        let resolution = cycle
            .resolution_worker
            .as_mut()
            .map(|worker| worker.take())
            .transpose()?
            .flatten();
        for d in [cycle.worker.take()?, resolution].into_iter().flatten() {
            engine.automation_event(
                self.clock.now()?,
                Source::Cycle {
                    source: Box::new(crate::automation::cycle::Input::Reply {
                        reply: d.reply,
                        received_ms: d.received_ms,
                        age_ms: millis(d.received.elapsed())?,
                        resolution_evidence: d.resolution_evidence.map(Box::new),
                    }),
                },
            )?;
            changed = true;
        }
        if cycle
            .clock_worker
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
        {
            let (generation, worker) = cycle
                .clock_worker
                .take()
                .ok_or(Error::Invalid("missing clock read"))?;
            let read = worker
                .join()
                .map_err(|_| Error::Invalid("clock reader panicked"))??;
            engine.finish_clock_refresh(generation, read)?;
        }
        if cycle.clock_worker.is_none() && cycle.last_clock.elapsed() >= Duration::from_secs(10) {
            if btc5 {
                let (generation, client) = engine.begin_clock_refresh()?;
                let worker = std::thread::Builder::new()
                    .name("btc5-venue-clock".into())
                    .spawn(move || client.read())?;
                cycle.clock_worker = Some((generation, worker));
            } else {
                engine.refresh_clock(true)?;
            }
            cycle.last_clock = Instant::now();
        }
        let discovery_due = !cycle.worker.pending && cycle.last.elapsed() >= Duration::from_secs(2);
        let resolution_due = cycle
            .resolution_worker
            .as_ref()
            .is_some_and(|worker| !worker.pending)
            && cycle.last_resolution.elapsed() >= Duration::from_secs(2);
        if discovery_due || resolution_due {
            let state = &engine
                .account
                .automation
                .as_ref()
                .and_then(|s| s.cycle.as_ref())
                .ok_or(Error::Invalid("automation cycle state"))?;
            let mut requests = state.requests(self.clock.now()?, cycle.resolution_cursor)?;
            if let Some(worker) = &mut cycle.resolution_worker {
                // The optional historical resolution always follows discovery.
                if matches!(
                    requests.last(),
                    Some(pm_feeds::LifecycleRequest::Resolve { .. })
                ) {
                    let request = requests
                        .pop()
                        .ok_or(Error::Invalid("automation resolution schedule"))?;
                    if resolution_due {
                        worker.submit(request)?;
                        cycle.last_resolution = Instant::now();
                        cycle.resolution_cursor = cycle.resolution_cursor.wrapping_add(1);
                    }
                }
            }
            if discovery_due {
                if let Some(index) = cycle.cursor.checked_rem(requests.len()) {
                    let request = requests
                        .get(index)
                        .ok_or(Error::Invalid("automation discovery index"))?
                        .clone();
                    if matches!(request, pm_feeds::LifecycleRequest::Resolve { .. }) {
                        cycle.resolution_cursor = cycle.resolution_cursor.wrapping_add(1);
                    }
                    cycle.worker.submit(request)?;
                    cycle.cursor = index.saturating_add(1);
                }
                cycle.last = Instant::now();
            }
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
            let width = self.book_width();
            require(
                wanted.len().is_multiple_of(width)
                    && old.len() == self.books.len().saturating_mul(width),
                "automation reader binding groups",
            )?;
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
            let start_book = if btc5 {
                MarketStream::start_btc5
            } else {
                MarketStream::start
            };
            for group in wanted.chunks_exact(width) {
                if let Some(i) = old
                    .chunks_exact(width)
                    .position(|existing| existing == group)
                {
                    self.books.push(
                        previous
                            .get_mut(i)
                            .and_then(Option::take)
                            .ok_or(Error::Invalid("automation reader ownership"))?,
                    );
                    resets.push(self.resets.get(i.saturating_add(1)).copied().flatten());
                } else {
                    let reader = match group {
                        [binding] => start_book(
                            &config.source(binding.book.condition),
                            pm_types::InstrumentId::new(binding.book.instrument)?,
                        )?,
                        [up, down]
                            if up.market == down.market
                                && up.leg == Leg::Up
                                && down.leg == Leg::Down
                                && up.book.condition == down.book.condition =>
                        {
                            let start = if engine
                                .account
                                .automation
                                .as_ref()
                                .is_some_and(|a| a.config.wvm_btc5())
                            {
                                MarketStream::start_wvm_pair
                            } else {
                                MarketStream::start_btc5_pair_notifying
                            };
                            let source = config.source(up.book.condition);
                            let ids = [
                                pm_types::InstrumentId::new(up.book.instrument)?,
                                pm_types::InstrumentId::new(down.book.instrument)?,
                            ];
                            #[cfg(unix)]
                            if let Some(socket) = &self.manager_book_socket {
                                MarketStream::start_manager_pair(
                                    &source,
                                    ids,
                                    socket,
                                    self.wake.clone(),
                                )?
                            } else {
                                start(&source, ids, self.wake.clone())?
                            }
                            #[cfg(not(unix))]
                            start(&source, ids, self.wake.clone())?
                        }
                        _ => return Err(Error::Invalid("automation reader pair binding")),
                    };
                    self.books.push(reader);
                    resets.push(None);
                }
            }
            self.resets = resets;
            // Remove old bindings immediately. Joining a retiring reader may
            // wait on its network timeout, so do not do it on the BTC5 path.
            for mut reader in previous.into_iter().flatten() {
                reader.request_stop();
                if btc5 {
                    self.retiring_books.push(reader);
                }
            }
            changed = true;
        }
        Ok(changed)
    }
    pub(super) fn save_drain_checkpoint(&mut self, engine: &mut Engine) -> Result<()> {
        self.clock
            .during_checkpoint(|| super::live_checkpoint::save_at_rest(engine))
    }

    pub(super) fn recovered(&self) -> bool {
        self.recovery.is_empty()
    }
    pub(super) fn cancellation_queued(&self, account: &Account) -> Result<bool> {
        if !self.btc5_low_latency()
            || !self.recovered()
            || account.runtime.as_ref().is_some_and(|r| r.cancel_all)
        {
            return Ok(false);
        }
        Ok(account.automation_cancellation()?.is_some())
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
            let view = Link {
                generation: s.generation,
                online: s.online,
                fault: s.fault,
            };
            if self.shared_btc5_books {
                links.push(view.clone());
            }
            links.push(view);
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
    fn record_btc5_batch(&self, engine: &mut Engine, frames: Vec<StreamInput>) -> Result<usize> {
        self.links(engine)?;
        let (input, discarded) = compact_btc5_batch(&engine.account, frames)?;
        engine.automation_event(self.clock.now()?, input)?;
        Ok(discarded)
    }
    fn book_width(&self) -> usize {
        if self.shared_btc5_books {
            2
        } else {
            1
        }
    }
    /// Inspect full-depth publications without consuming an input or advancing
    /// the Binance cursor used by the live order's final send gate.
    #[cfg(unix)]
    pub(super) fn preview_wal_market(
        &self,
        account: &Account,
        seen: &mut Vec<Option<(u64, u64)>>,
        last_reference: &mut Option<u64>,
    ) -> Result<Option<crate::automation::Event>> {
        let state = sources(account)?;
        for (index, link) in self.observed()?.iter().enumerate() {
            if state.link(index)? != link {
                return Ok(None);
            }
        }
        let ReferenceFeed::Binance(reference) = &self.reference else {
            return Ok(None);
        };
        let pending_reference = reference.peek_unconsumed()?;
        let reference_version = pending_reference.as_ref().and_then(|r| match r {
            StreamInput::BinanceBtc { spot, .. } => spot.last().map(|p| p.0),
            _ => None,
        });
        let mut changed = reference_version != *last_reference;
        *last_reference = reference_version;
        let mut frames: Vec<_> = pending_reference.into_iter().collect();
        seen.resize(self.books.len(), None);
        for (index, (book, previous)) in self.books.iter().zip(seen.iter_mut()).enumerate() {
            if let Some(image) = book.peek_pair_depth()? {
                let version = Some((image.generation, image.sequence));
                changed |= version != *previous;
                *previous = version;
                frames.push(StreamInput::WvmPairDepth {
                    first_source: index.saturating_mul(self.book_width()).saturating_add(1),
                    depth: Box::new((*image).clone()),
                });
            }
        }
        if !changed || frames.is_empty() {
            return Ok(None);
        }
        let sequence = account
            .automation
            .as_ref()
            .and_then(|s| s.sequence.checked_add(1))
            .ok_or(Error::Invalid("automation sequence exhaustion"))?;
        Ok(Some(crate::automation::Event {
            sequence,
            at_ms: self.clock.now()?,
            input: Source::Btc5Frames { frames },
        }))
    }

    pub(super) fn advance(&mut self, engine: &mut Engine) -> Result<bool> {
        let cycle_changed = self.advance_cycle(engine)?;
        let mut changed = self.links(engine)? || cycle_changed;
        if self.btc5_low_latency() {
            let started = Instant::now();
            let mut frames: Vec<_> = self.reference.take()?.into_iter().collect();
            let mut book_bytes: usize = 0;
            let mut drained = 0usize;
            let mut discarded = 0usize;
            let mut producer_fenced = 0usize;
            let mut oldest_ms = 0;
            for (index, reader) in self.books.iter().enumerate() {
                if let Some(depth) = reader.take_pair_depth()? {
                    let now = self.clock.now()?;
                    oldest_ms = oldest_ms.max(
                        depth
                            .legs
                            .iter()
                            .map(|leg| now.saturating_sub(leg.received_ns / 1_000_000))
                            .max()
                            .unwrap_or(0),
                    );
                    frames.push(StreamInput::WvmPairDepth {
                        first_source: index.saturating_mul(self.book_width()).saturating_add(1),
                        depth: Box::new(depth),
                    });
                    discarded = discarded.saturating_add(
                        self.record_btc5_batch(engine, std::mem::take(&mut frames))?,
                    );
                    drained = drained.saturating_add(1);
                    changed = true;
                }
            }
            // Drain already-queued frames fairly across outcomes. This does not
            // wait for another event or skip intermediate book updates.
            // A paired WVM feed can deliver the full 32-frame budget on one socket.
            #[cfg(unix)]
            let passes = if engine.wvm_wal.is_some() { 32 } else { 8 };
            #[cfg(not(unix))]
            let passes = 8;
            'drain: for _ in 0..passes {
                let mut progressed = false;
                for (index, reader) in self.books.iter().enumerate() {
                    if reader.samples_pair() {
                        continue;
                    }
                    if drained == 32 {
                        break 'drain;
                    }
                    let (delivery, obsolete) = reader.take_btc5()?;
                    producer_fenced = producer_fenced.saturating_add(obsolete);
                    if let Some(delivery) = delivery {
                        progressed = true;
                        drained = drained.saturating_add(1);
                        let age_ms = millis(delivery.received.elapsed())?;
                        oldest_ms = oldest_ms.max(age_ms);
                        let size = match &delivery.event {
                            pm_feeds::StreamEvent::Frame { text, .. } => text.len(),
                            _ => 0,
                        };
                        let source = index.saturating_mul(self.book_width()).saturating_add(1);
                        let input = if self.shared_btc5_books {
                            StreamInput::MarketPairRecoverable {
                                first_source: source,
                                age_ms,
                                event: delivery.event,
                            }
                        } else {
                            StreamInput::Market {
                                source,
                                age_ms,
                                event: delivery.event,
                            }
                        };
                        // Bound the journal record even if all text bytes need
                        // JSON escaping. A large snapshot retains its own record.
                        const BATCH_BOOK_BYTES: usize = 96 * 1024;
                        if book_bytes.saturating_add(size) > BATCH_BOOK_BYTES && !frames.is_empty()
                        {
                            discarded = discarded.saturating_add(
                                self.record_btc5_batch(engine, std::mem::take(&mut frames))?,
                            );
                            book_bytes = 0;
                            changed = true;
                        }
                        if size > BATCH_BOOK_BYTES {
                            self.links(engine)?;
                            if obsolete_market_frame(&input, sources(&engine.account)?) {
                                engine.automation_event(self.clock.now()?, Source::Clock)?;
                                discarded = discarded.saturating_add(1);
                            } else {
                                self.record(engine, input)?;
                            }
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
                discarded = discarded.saturating_add(self.record_btc5_batch(engine, frames)?);
                changed = true;
            }
            if drained > 0 || producer_fenced > 0 {
                self.last_book_batch = Some(BookBatch {
                    frames: drained.saturating_add(producer_fenced),
                    discarded_frames: discarded.saturating_add(producer_fenced),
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
        let width = self.book_width();
        let now = self.clock.now()?;
        for (index, reset) in self.resets.iter_mut().enumerate() {
            let first = if index == 0 {
                0
            } else {
                index
                    .saturating_sub(1)
                    .saturating_mul(width)
                    .saturating_add(1)
            };
            let link = state.link(first)?;
            let fenced = if index == 0 {
                state.reference_fenced
            } else {
                let offset = first.saturating_sub(1);
                state
                    .books
                    .get(offset..offset.saturating_add(width))
                    .ok_or(Error::Invalid("automation reset sources"))?
                    .iter()
                    .any(|b| b.needs_resnapshot(now))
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
    fn dispatch_hold(&mut self, engine: &Engine, id: u64, reason: &'static str) {
        self.dispatch_reason = reason;
        if self.last_shadow_hold != Some((id, reason)) {
            self.last_shadow_hold = Some((id, reason));
            #[cfg(unix)]
            engine.btc5_log_shadow_dispatch_hold(id, reason);
            #[cfg(not(unix))]
            let _ = engine;
        }
    }

    /// Scheduling hint only. The dispatch and transport gates validate again after selection.
    pub(super) fn ready_wvm_place(&self, account: &Account) -> bool {
        if !self.recovered() || account.alarm || account.financial_pending() {
            return false;
        }
        let Ok(now) = self.clock.now() else {
            return false;
        };
        account.execution.orders().values().any(|order| {
            order.unsigned
                && order.core().active()
                && account
                    .wvm_send_deadline(order.input.id)
                    .is_some_and(|end| now <= end)
                && account.automation_sendable(&order.input, now).is_ok()
        })
    }
    pub(super) fn dispatch(
        &mut self,
        engine: &mut Engine,
        route: Transport<'_>,
        maintenance_fresh: bool,
        input_event: bool,
        dispatch_wakeup: bool,
    ) -> Result<()> {
        let clock_due = self.last_dispatch.elapsed() >= Duration::from_millis(100);
        if !clock_due && !dispatch_wakeup && !(input_event && self.btc5_low_latency()) {
            return Ok(());
        }
        if clock_due || input_event {
            self.last_dispatch = Instant::now();
        }
        self.links(engine)?;
        // The BTC5 order paths record a qualified point before preparing an
        // order and check the same lease at the write. Avoid syncing a clock
        // record for every market-data wake when there is no order to send.
        if self.cycle.is_some() && !self.btc5_low_latency() {
            engine.check_runtime_clock()?;
        }
        engine.tick_order_account()?;
        engine.release_automation_cost(self.clock.now()?)?;
        if clock_due && !(input_event && self.btc5_low_latency()) {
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
        // WVM selects using the same wall clock as placement. Otherwise an
        // old Check can block selection until another order refreshes it.
        #[cfg(unix)]
        let wvm = engine.wvm_wal.is_some();
        #[cfg(not(unix))]
        let wvm = false;
        let action = if wvm {
            let now = self.clock.now()?;
            if engine
                .account
                .clock
                .as_ref()
                .is_some_and(|clock| now.saturating_sub(clock.as_of_ns / 1_000_000) >= 1_500)
                && engine
                    .account
                    .execution
                    .orders()
                    .values()
                    .any(|order| order.unsigned && order.core().active())
                && engine.account.automation_cancellation()?.is_none()
            {
                engine.check_runtime_clock()?;
            }
            engine.account.automation_action_at(self.clock.now()?)?
        } else {
            engine.account.automation_action()?
        };
        #[cfg(unix)]
        if wvm && !matches!(action, Some((_, true))) {
            let now = self.clock.now()?;
            if let Some(id) = engine
                .account
                .execution
                .orders()
                .iter()
                .find_map(|(id, order)| {
                    (order.unsigned
                        && order.core().active()
                        && engine
                            .account
                            .wvm_send_deadline(*id)
                            .is_some_and(|deadline| now > deadline))
                    .then_some(*id)
                })
            {
                engine.withhold_wvm(id, false, now)?;
                self.dispatch_reason = "wvm-plan-expired";
                return Ok(());
            }
        }
        let Some((id, cancel)) = action else {
            #[cfg(unix)]
            engine.prime_wvm_signatures();
            self.dispatch_reason = "no-eligible-action";
            return Ok(());
        };
        if cancel {
            if self.btc5_low_latency() {
                // Let a companion DELETE go out before a synchronous order
                // lookup. The normal owner poll still proves terminal fills.
                engine.send_cancel_resident(route, id)?;
            } else {
                engine.cancel(route, id)?;
            }
            self.dispatch_reason = "cancellation-dispatched";
            return Ok(());
        }
        if !maintenance_fresh {
            self.dispatch_hold(engine, id, "maintenance-scan-stale");
            return Ok(());
        }
        if engine.automatic_placement_route(route).is_err() {
            self.dispatch_hold(engine, id, "production-placement-held");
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
            self.dispatch_hold(engine, id, "account-placement-held");
            return Ok(());
        }
        #[cfg(unix)]
        if wvm {
            if let Some(age_ms) = engine.account.wvm_maker_recheck_age(id, self.clock.now()?) {
                // Consume the latest paired depth and Binance update using the
                // journal owner's regular cursors. Even with no market update,
                // value the remaining window at the current clock.
                let mut frames: Vec<_> = self.reference.take()?.into_iter().collect();
                for (index, reader) in self.books.iter().enumerate() {
                    if let Some(depth) = reader.take_pair_depth()? {
                        frames.push(StreamInput::WvmPairDepth {
                            first_source: index.saturating_mul(self.book_width()).saturating_add(1),
                            depth: Box::new(depth),
                        });
                    }
                }
                self.record_btc5_batch(engine, frames)?;
                let eligible =
                    engine.account.automation_action_at(self.clock.now()?)? == Some((id, false));
                engine.btc5_log_maker_recheck(id, age_ms, eligible);
                if !eligible {
                    self.dispatch_hold(engine, id, "wvm-maker-changed-on-recheck");
                    return Ok(());
                }
            }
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
            self.dispatch_hold(engine, id, "account-risk-or-policy-held");
            return Ok(());
        }
        let source_state = sources(&engine.account)?;
        let expected = (0..source_state.books.len().saturating_add(1))
            .map(|i| source_state.link(i).cloned())
            .collect::<Result<Vec<_>>>()?;
        let latest_buy = engine
            .account
            .automation
            .as_ref()
            .and_then(|state| state.planned_spec(id))
            .and_then(|spec| {
                source_state
                    .books
                    .iter()
                    .enumerate()
                    .find(|(_, b)| b.binding.market == spec.market && b.binding.leg == spec.leg)
                    .map(|(offset, b)| (offset, spec.clone(), b.link.generation))
            });
        #[cfg(unix)]
        let post_gate = if engine.wvm_wal.is_some() {
            let (offset, spec, generation) = latest_buy
                .as_ref()
                .ok_or(Error::Invalid("WVM missing target market"))?;
            let now = self.clock.now()?;
            let deadline = engine
                .account
                .wvm_send_deadline(id)
                .ok_or(Error::Invalid("WVM send deadline"))?;
            if now > deadline {
                engine.withhold_wvm(id, false, now)?;
                return Ok(());
            }
            let remaining = std::time::Duration::from_millis(deadline.saturating_sub(now));
            let expires = Instant::now()
                .checked_add(remaining)
                .ok_or(Error::Invalid("WVM send deadline"))?;
            let lease = self
                .books
                .get(offset / 2)
                .filter(|_| self.shared_btc5_books)
                .and_then(|r| {
                    r.buy_lease(
                        *generation,
                        offset % 2,
                        spec.price_pips,
                        spec.qty_micros,
                        spec.kind == crate::strategy_runtime::Kind::Maker,
                    )
                })
                .ok_or(Error::Invalid("WVM missing paired reader"))?;
            let ReferenceFeed::Binance(reference) = &self.reference else {
                return Err(Error::Invalid("WVM missing Binance feed"));
            };
            let (reference, decided_close) = reference
                .websocket()
                .ok_or(Error::Invalid("WVM missing Binance websocket"))?;
            let user_watermark = engine.wvm_user_watermark.clone();
            let working_hashes: Vec<_> = engine
                .account
                .execution
                .orders()
                .values()
                .filter(|o| !o.unsigned && (!o.terminal() || o.core().risk().needs_reconcile()))
                .map(|o| o.hash)
                .collect();
            Some(pm_venue::PostGate::new(move || {
                if user_watermark
                    .as_ref()
                    .is_some_and(|seen| !seen.current(&working_hashes))
                {
                    return false;
                }
                let Ok(ns) = pm_venue::wall_time_ns() else {
                    return false;
                };
                let now = ns / 1_000_000;
                reference.with_fresh_history(pm_feeds::BinanceSymbol::BtcUsdt, now, |history| {
                    history
                        .spot()
                        .back()
                        .is_some_and(|p| p.at_ms == decided_close)
                }) == Some(true)
                    && lease.allows_current()
                    && Instant::now() <= expires
                    && now <= deadline
            }))
        } else {
            None
        };
        #[cfg(not(unix))]
        let post_gate = None;
        let gate = || {
            let now = self.clock.now()?;
            #[cfg(unix)]
            if wvm {
                require(
                    latest_buy.as_ref().is_some_and(|(_, spec, _)| {
                        now <= spec.ready_ms.saturating_add(250).min(spec.expires_ms)
                    }),
                    "WVM intent expired",
                )?;
            }
            let observed = self.observed()?;
            let links_ready = if wvm {
                latest_buy.as_ref().is_some_and(|(offset, _, _)| {
                    wvm_order_links_ready(&expected, &observed, *offset)
                })
            } else {
                observed == expected && observed.iter().all(|l| l.online)
            };
            require(links_ready, "automation live links held")?;
            if let Some((offset, spec, generation)) = &latest_buy {
                if let Some(reader) = self
                    .books
                    .get(offset / 2)
                    .filter(|r| r.samples_pair() && self.shared_btc5_books)
                {
                    require(
                        reader.pair_allows_buy(
                            *generation,
                            offset % 2,
                            now,
                            spec.price_pips,
                            spec.qty_micros,
                            spec.kind == crate::strategy_runtime::Kind::Maker,
                        ),
                        "WVM latest depth held",
                    )?;
                }
            }
            Ok(())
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
            engine.place_guarded(route, input, true, None, post_gate, &gate)
        };
        match result {
            Ok(()) => self.dispatch_reason = "placement-dispatched",
            // These checks precede every Prepared append. Everything else stops;
            // a journal/invariant error must never be treated as transient readiness.
            Err(Error::Invalid(
                reason @ ("automation live links held"
                | "automation dispatch held"
                | "automation dispatch stale book"
                | "WVM latest depth held"
                | "WVM intent expired"
                | "WVM dispatch stale depth"
                | "WVM dispatch price or size changed"
                | "WVM order changed before dispatch"
                | "WVM position changed since plan"
                | "BTC5 hedge changed before dispatch"
                | "BTC5 Maker crosses current book"
                | "BTC5 pilot placement held"
                | "BTC5 venue clock held"
                | "automation cycle metadata held"
                | "automation cycle clock held"
                | "automation cycle order held"),
            )) => {
                if wvm && engine.writer.has_buffered_records() {
                    // These failures occur before any send authority is appended.
                    // Finish the plan/check facts even if this quote never retries.
                    commit(&mut engine.writer)?;
                }
                self.dispatch_hold(engine, id, reason);
                self.dispatch_reason = "source-changed-before-prepared";
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }
    pub(super) fn view(&self, account: &Account) -> Result<serde_json::Value> {
        let sources = sources(account)?;
        let shadow = account
            .automation
            .as_ref()
            .filter(|state| {
                state.paused
                    && state
                        .cycle
                        .as_ref()
                        .is_some_and(|cycle| cycle.policy.fixed_cent_grid())
            })
            .map(|state| {
                Ok::<_, Error>(serde_json::json!({
                    "at_ms": state.now,
                    "valuations": account.market_valuations(false)?,
                }))
            })
            .transpose()?;
        let market_validation_failures: Vec<_> = sources
            .books
            .iter()
            .filter_map(|book| {
                book.last_validation_failure.as_ref().map(|failure| {
                    serde_json::json!({"market":book.binding.market,"leg":book.binding.leg,"failure":failure})
                })
            })
            .collect();
        let mut view = serde_json::json!({"enabled":true,"strategy_driven":true,"current_links":self.observed()?,
            "recorded_sources":sources.view()?,"market_validation_failures":market_validation_failures,
            "startup_queries_remaining":self.recovery.len(),
            "dispatch_reason":self.dispatch_reason,"local_clock":self.clock.view(),"last_pair_timing":self.last_pair_timing,
            "last_book_batch":self.last_book_batch,
            "latest_pair_readers":self.books.iter().filter_map(MarketStream::pair_counters).collect::<Vec<_>>(),
            "cycle":account.automation.as_ref().and_then(|s| s.cycle.as_ref()),
            "production_qualified":false});
        if let Some(shadow) = shadow {
            view["shadow_valuation"] = shadow;
        }
        Ok(view)
    }
}

#[cfg(test)]
mod wvm_dispatch_link_tests {
    use super::*;
    #[test]
    fn warming_another_window_cannot_block_current_orders() {
        let expected = vec![
            Link {
                online: true,
                generation: 1,
                fault: None
            };
            5
        ];
        let mut current = expected.clone();
        current[1].online = false;
        assert!(wvm_order_links_ready(&expected, &current, 2));
        assert!(wvm_order_links_ready(&expected, &current, 3));
        assert!(!wvm_order_links_ready(&expected, &current, 0));
        current[4].generation = 2;
        assert!(!wvm_order_links_ready(&expected, &current, 2));
        current.clone_from(&expected);
        current[0].online = false;
        assert!(!wvm_order_links_ready(&expected, &current, 2));
        assert!(!wvm_order_links_ready(&expected, &expected, 4));
    }
}
