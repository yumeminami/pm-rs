//! Adapt bounded public feed workers to the runner's monotonic receipt clock.
//! Worker stalls and dropped data cannot delay the runner's heartbeat.
mod books;
mod windows;

use crate::{
    config::Config,
    guard::Probes,
    registry::{wall_ms, RUNTIME_SHA},
    runner::{self, Exit, Observation, Options},
    summary::{FeedCounters, LiveObservation},
};
use pm_feeds::{gamma, public_probe, spot_stream, BinanceHistory, BinanceSymbol};
use pm_strategy::{Asset, Event, Venue};
use serde_json::{json, Value};
use std::{
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const BINANCE_PRIMARY: &str = "https://api.binance.com";
const BINANCE_PUBLIC: &str = "https://data-api.binance.vision";

#[derive(Clone)]
struct Output {
    queue: SyncSender<Observation>,
    status: Arc<Status>,
}

#[derive(Default)]
struct Status {
    stop: AtomicBool,
    dropped: AtomicU64,
    spot_dropped: AtomicU64,
    spot_gaps: AtomicU64,
    spot_connections: AtomicU64,
    discovery_missed: AtomicU64,
    discovery_late: AtomicU64,
    final_price_count: AtomicU64,
    final_price_delay: AtomicU64,
    final_price_max: AtomicU64,
    print_side_match: AtomicU64,
    print_side_opposite: AtomicU64,
    print_side_both: AtomicU64,
    print_side_neither: AtomicU64,
    book_checks: AtomicU64,
    book_checks_unavailable: AtomicU64,
}

impl Output {
    fn send(&self, event: impl Into<Observation>) -> bool {
        match self.queue.try_send(event.into()) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.status.dropped.fetch_add(1, Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    fn critical(&self, observation: impl Into<Observation>) {
        let observation = observation.into();
        while self.running() {
            if self.send(observation.clone()) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn running(&self) -> bool {
        !self.status.stop.load(Relaxed)
    }

    fn wait_until(&self, deadline: u64) {
        while self.running() {
            let remaining = deadline.saturating_sub(now());
            if remaining == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(remaining.min(100)));
        }
    }
}

fn now() -> u64 {
    wall_ms().unwrap_or_default()
}

struct Source {
    queue: Receiver<Observation>,
    status: Arc<Status>,
    pending: Option<Observation>,
    last: u64,
    last_tick: u64,
    next_tick: u64,
}

impl Source {
    fn channel(at: u64) -> (Self, Output) {
        let (queue, receiver) = mpsc::sync_channel(1024);
        let status = Arc::new(Status::default());
        (
            Self {
                queue: receiver,
                status: status.clone(),
                pending: None,
                last: at.saturating_sub(1),
                last_tick: at.saturating_sub(1),
                next_tick: at,
            },
            Output { queue, status },
        )
    }

    fn poll_at(&mut self, wall: u64) -> Option<Observation> {
        let candidate = self.pending.take().or_else(|| self.queue.try_recv().ok());
        if wall >= self.next_tick
            && candidate
                .as_ref()
                .is_none_or(|obs| obs.at_ms() > self.next_tick)
        {
            self.pending = candidate;
            let at_ms = self.next_tick;
            self.last_tick = at_ms;
            self.last = at_ms;
            self.next_tick = at_ms.saturating_add(1000);
            let mut tick = Observation::from(Event::Tick { at_ms });
            tick.live = Some(LiveObservation::Heartbeat(FeedCounters {
                drops: self.status.dropped.load(Relaxed),
                spot_drops: self.status.spot_dropped.load(Relaxed),
                spot_gaps: self.status.spot_gaps.load(Relaxed),
                spot_connections: self.status.spot_connections.load(Relaxed),
                discovery_missed: self.status.discovery_missed.load(Relaxed),
                discovery_late: self.status.discovery_late.load(Relaxed),
                final_price_count: self.status.final_price_count.load(Relaxed),
                final_price_delay_sum_ms: self.status.final_price_delay.load(Relaxed),
                final_price_delay_max_ms: self.status.final_price_max.load(Relaxed),
                print_side_expected: self.status.print_side_match.load(Relaxed),
                print_side_opposite: self.status.print_side_opposite.load(Relaxed),
                print_side_both: self.status.print_side_both.load(Relaxed),
                print_side_neither: self.status.print_side_neither.load(Relaxed),
                book_checks: self.status.book_checks.load(Relaxed),
                book_checks_unavailable: self.status.book_checks_unavailable.load(Relaxed),
            }));
            return Some(tick);
        }
        let mut observation = candidate?;
        let at = observation
            .at_ms()
            .max(self.last)
            .max(self.last_tick.saturating_add(1));
        if at > self.next_tick {
            self.pending = Some(observation);
            return None;
        }
        set_time(&mut observation.event, at);
        self.last = at;
        Some(observation)
    }
}

impl Iterator for Source {
    type Item = io::Result<Observation>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let wall = match wall_ms() {
                Ok(wall) => wall,
                Err(error) => return Some(Err(error)),
            };
            if let Some(observation) = self.poll_at(wall) {
                return Some(Ok(observation));
            }
            let wait = Duration::from_millis(self.next_tick.saturating_sub(wall).clamp(1, 100));
            if self.pending.is_some() {
                thread::sleep(wait);
            } else {
                match self.queue.recv_timeout(wait) {
                    Ok(observation) => self.pending = Some(observation),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                }
            }
        }
    }
}

fn set_time(event: &mut Event, at: u64) {
    match event {
        Event::Print(print) => print.at_ms = at,
        Event::WindowOpen { at_ms, .. }
        | Event::Book { at_ms, .. }
        | Event::BookVerified { at_ms, .. }
        | Event::FeedGap { at_ms, .. }
        | Event::FeeSchedule { at_ms, .. }
        | Event::StrikeKnown { at_ms, .. }
        | Event::VenueTrade { at_ms, .. }
        | Event::ClockSkew { at_ms, .. }
        | Event::WindowResolved { at_ms, .. }
        | Event::Tick { at_ms } => *at_ms = at,
    }
}

struct Workers {
    output: Output,
    handles: Vec<JoinHandle<()>>,
}

impl Workers {
    fn spawn(&mut self, work: impl FnOnce(Output) + Send + 'static) -> io::Result<()> {
        let output = self.output.clone();
        self.handles
            .push(thread::Builder::new().spawn(move || work(output))?);
        Ok(())
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.output.status.stop.store(true, Relaxed);
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn spot(output: Output, venue: spot_stream::Venue, assets: Vec<Asset>) {
    let Ok(feed) = spot_stream::SpotStream::start(venue, venue.endpoint()) else {
        return;
    };
    let mut drops = 0;
    let mut exchanges = [0, 0];
    while output.running() {
        let total = feed.dropped();
        output
            .status
            .spot_dropped
            .fetch_add(total.saturating_sub(drops), Relaxed);
        drops = total;
        match feed.take() {
            Some(spot_stream::Notice::Trade(trade)) => {
                let (asset, latest) = match trade.asset {
                    spot_stream::Asset::Btc => (Asset::Btc, exchanges.first_mut()),
                    spot_stream::Asset::Eth => (Asset::Eth, exchanges.get_mut(1)),
                };
                if let Some(latest) = latest.filter(|_| assets.contains(&asset)) {
                    if trade.exchange_ms >= *latest
                        && trade.received_ms.abs_diff(trade.exchange_ms) <= 2000
                        && now().saturating_sub(trade.received_ms) <= 2000
                    {
                        *latest = trade.exchange_ms;
                        output.send(Event::VenueTrade {
                            at_ms: trade.received_ms,
                            asset,
                            venue: match venue {
                                spot_stream::Venue::Coinbase => Venue::Coinbase,
                                spot_stream::Venue::Hyperliquid => Venue::Hyperliquid,
                            },
                            price_micros: trade.price_micros,
                        });
                    }
                }
            }
            Some(spot_stream::Notice::Gap) => {
                output.status.spot_gaps.fetch_add(1, Relaxed);
            }
            Some(spot_stream::Notice::Connected) => {
                output.status.spot_connections.fetch_add(1, Relaxed);
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn binance(output: Output, asset: Asset, origin: &str) {
    let symbol = match asset {
        Asset::Btc => BinanceSymbol::BtcUsdt,
        Asset::Eth => BinanceSymbol::EthUsdt,
    };
    let Ok(mut history) = BinanceHistory::with_origin(symbol, origin) else {
        return;
    };
    while output.running() {
        let request = now();
        if history.refresh(request).is_ok_and(|count| count > 0) {
            let at_ms = now();
            if let Some(point) = history
                .spot()
                .back()
                .filter(|p| at_ms.saturating_sub(p.at_ms) <= 2000)
            {
                output.send(Event::VenueTrade {
                    at_ms,
                    asset,
                    venue: Venue::Binance,
                    price_micros: point.price_micros,
                });
            }
        }
        output.wait_until(request.saturating_add(1000));
    }
}

fn clock(output: Output, gamma_origin: &str) {
    while output.running() {
        let start = now();
        let reply = gamma::status(gamma_origin);
        let end = now();
        let skew = if let Ok((200, Some(date))) = reply {
            // Date truncates to a second. Estimate the offset at the RTT midpoint.
            let midpoint = start.saturating_add(end.saturating_sub(start) / 2);
            midpoint.abs_diff(date.saturating_add(500))
        } else {
            u64::MAX
        };
        output.critical(Event::ClockSkew {
            at_ms: end,
            abs_skew_ms: skew,
        });
        output.wait_until(start.saturating_add(if skew == u64::MAX { 5000 } else { 300_000 }));
    }
}

pub fn serve(config: &Config, digest: &str, state: &Path) -> io::Result<Exit> {
    if config.replay_only || config.budgets.min_free_bytes == 0 {
        return Err(crate::invalid(
            "serve requires a live config with a positive disk floor",
        ));
    }
    let (source, output) =
        Source::channel((wall_ms()? / 1000).saturating_add(1).saturating_mul(1000));
    let mut workers = Workers {
        output,
        handles: Vec::new(),
    };
    runner::run_with_start(
        config,
        digest,
        state,
        source,
        Options {
            probes: Probes::default(),
            runtime: RUNTIME_SHA,
            mode: "live",
        },
        |pack| start_workers(&mut workers, config, pack),
    )
}

fn start_workers(
    workers: &mut Workers,
    config: &Config,
    pack: &pm_strategy::Pack,
) -> io::Result<()> {
    let assets: Vec<_> = config
        .assets
        .iter()
        .map(|a| if a == "btc" { Asset::Btc } else { Asset::Eth })
        .collect();
    for venue in [
        spot_stream::Venue::Coinbase,
        spot_stream::Venue::Hyperliquid,
    ] {
        let assets = assets.clone();
        workers.spawn(move |output| spot(output, venue, assets))?;
    }
    let origin = config.gamma_origin.clone();
    workers.spawn(move |output| clock(output, &origin))?;
    for &asset in &assets {
        let origin = config.binance_origin.clone();
        workers.spawn(move |output| binance(output, asset, &origin))?;
        for len_s in [300, 900] {
            let endpoints = windows::Endpoints {
                gamma: config.gamma_origin.clone(),
                market: config.ws_endpoint.clone(),
                book: "https://clob.polymarket.com".into(),
            };
            workers.spawn(move |output| windows::discover(output, asset, len_s, &endpoints))?;
        }
    }

    for id in pack
        .accounts()
        .flat_map(|(_, account)| account.positions().keys().copied())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let now_s = now() / 1000;
        let end = id.t0_s.saturating_add(u64::from(id.len_s));
        if end <= now_s && now_s <= end.saturating_add(21_600) {
            let origin = config.gamma_origin.clone();
            workers.spawn(move |output| windows::recover(output, id, &origin))?;
        }
    }
    Ok(())
}

pub fn probe(config: &Config) -> Value {
    type Check<'a> = (
        &'static str,
        Box<dyn FnOnce() -> pm_feeds::Result<Option<u16>> + Send + 'a>,
    );
    let checks: [Check<'_>; 7] = [
        (
            "coinbase_ws",
            Box::new(|| {
                public_probe::websocket(public_probe::Feed::Spot(spot_stream::Venue::Coinbase))
                    .map(|()| None)
            }),
        ),
        (
            "hyperliquid_ws",
            Box::new(|| {
                public_probe::websocket(public_probe::Feed::Spot(spot_stream::Venue::Hyperliquid))
                    .map(|()| None)
            }),
        ),
        (
            "polymarket_ws",
            Box::new(|| {
                public_probe::websocket(public_probe::Feed::Market(&config.ws_endpoint))
                    .map(|()| None)
            }),
        ),
        (
            "okx_ws",
            Box::new(|| public_probe::websocket(public_probe::Feed::Okx).map(|()| None)),
        ),
        (
            "gamma",
            Box::new(|| gamma::status(&config.gamma_origin).map(|(status, _)| Some(status))),
        ),
        (
            "api.binance.com",
            Box::new(|| BinanceHistory::probe(BINANCE_PRIMARY).map(Some)),
        ),
        (
            "data-api.binance.vision",
            Box::new(|| BinanceHistory::probe(BINANCE_PUBLIC).map(Some)),
        ),
    ];
    let results: serde_json::Map<_, _> = thread::scope(|scope| {
        let jobs: Vec<_> = checks.into_iter().map(|(name, check)| {
            (name, scope.spawn(move || {
                let start = Instant::now();
                let result = check();
                let elapsed = start.elapsed().as_millis();
                match result {
                    Ok(status) => json!({"ok":status.is_none_or(|s| s == 200), "status":status, "latency_ms":elapsed}),
                    Err(error) => json!({"ok":false, "status":null, "latency_ms":elapsed, "error":error.to_string()}),
                }
            }))
        }).collect();
        jobs.into_iter()
            .map(|(name, job)| {
                (
                    name.to_owned(),
                    job.join()
                        .unwrap_or_else(|_| json!({"ok":false, "error":"probe worker stopped"})),
                )
            })
            .collect()
    });
    json!({"checks":results})
}

#[cfg(test)]
mod tests;
