//! Public CLOB books and market discovery for the Rust Paper accounts.
mod execution;
mod status;
use crate::{
    gamma, outcome_venues::now_ms, AskHistory, BookTracker, Error, ManagerSeries, MarketFact,
    MarketStream, ObservedAsk, Result, StreamConfig, StreamEvent,
};
use pm_types::InstrumentId;
use serde::Deserialize;
use serde_json::{json, Number, Value};
use std::{
    collections::BTreeMap,
    fs::{self, Permissions},
    io::{self, BufRead, BufReader, Read, Write},
    net::SocketAddr,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Condvar, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const GAMMA: &str = "https://gamma-api.polymarket.com";
const MARKET_WS: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/market";
const WINDOW_S: u64 = 300;
const PREWARM_S: u64 = 75;
const RETIRE_S: u64 = 15;
const DEPTH_MS: u64 = 2_000;
const MAX_CLIENTS: usize = 32;
const REQUEST_LIMIT: u64 = 4_096;

fn fixed(value: u64, scale: u64, width: usize) -> Option<Number> {
    let whole = value.checked_div(scale)?;
    let fraction = value.checked_rem(scale)?;
    format!("{whole}.{fraction:0width$}").parse().ok()
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum Request {
    Cache,
    WvmPair {
        up_token: String,
        down_token: String,
        after: Option<[u64; 3]>,
    },
    WvmHead {
        up_token: String,
        down_token: String,
        cursor: [u64; 3],
    },
    WaitForUpdate {
        revision: i64,
        timeout: f64,
    },
    Book {
        token: String,
    },
    Depth {
        token: String,
        now: Option<Number>,
        max_age: Number,
    },
    BookPair {
        up_token: String,
        down_token: String,
    },
    WaitBookPair {
        up_token: String,
        down_token: String,
        revision: i64,
        timeout: f64,
    },
    BookAskHistory {
        up_token: String,
        down_token: String,
        decision_ns: u64,
    },
}

struct OutcomeBook {
    token: String,
    tracker: BookTracker,
    received_ms: Option<u64>,
    received_ns: Option<u64>,
    execution_cursor: u64,
    sequence: u64,
    history: AskHistory,
}

impl OutcomeBook {
    fn apply(&mut self, frames: &[StreamEvent], now: u64) -> Result<bool> {
        let event = frames
            .last()
            .ok_or(Error::Field("Paper feed empty delivery"))?;
        let (facts, fault) = if event.is_price_change() {
            self.tracker.apply_change_group(frames)?
        } else {
            self.tracker.apply_diagnosed(event)?
        };
        if let Some(fault) = fault {
            return Err(Error::Field(fault));
        }
        if !self.tracker.ready() {
            return Ok(self.invalidate(now));
        }
        let StreamEvent::Frame { received_ns, .. } = event else {
            return Ok(false);
        };
        let tick_changed = facts
            .iter()
            .any(|fact| matches!(fact, MarketFact::Tick { .. }));
        if tick_changed {
            self.execution_cursor = self.tracker.cursor();
        }
        if !facts.iter().any(|fact| {
            matches!(
                fact,
                MarketFact::Snapshot { .. } | MarketFact::Changes { .. }
            )
        }) {
            return Ok(false);
        }
        let received = received_ns / 1_000_000;
        self.received_ms = Some(received);
        self.received_ns = Some(*received_ns);
        self.execution_cursor = self.tracker.cursor();
        self.sequence = self.sequence.saturating_add(1);
        let ask = self
            .tracker
            .depth()
            .best_ask()
            .map(|(price, size)| ObservedAsk {
                received_ms: received,
                price_pips: price.pips(),
                size_micros: size.micros(),
            });
        self.history.record(now, ask);
        Ok(true)
    }

    fn invalidate(&mut self, now: u64) -> bool {
        self.received_ns = None;
        self.execution_cursor = 0;
        let had_depth = self.received_ms.take().is_some();
        self.history.record(now, None);
        had_depth
    }

    fn book(&self, now: u64) -> Option<Value> {
        let received = self.received_ms?;
        if now.checked_sub(received)? >= 15_000 {
            return None;
        }
        let book = self.tracker.depth();
        let bid = book.best_bid();
        let ask = book.best_ask();
        let price = |level: pm_types::BookLevel| fixed(u64::from(level.0.pips()), 10_000, 4);
        let size =
            |level: pm_types::BookLevel| fixed(level.1.micros().unsigned_abs(), 1_000_000, 6);
        let at = fixed(received, 1_000, 3);
        Some(json!({
            "bid": bid.map(price), "ask": ask.map(price),
            "bid_size": bid.map(size), "ask_size": ask.map(size),
            "ts": at, "depth_ts": bid.zip(ask).map(|_| at),
        }))
    }

    fn depth(&self, now: u64, max_age_ms: u64) -> Option<Value> {
        let received = self.received_ms?;
        if now.checked_sub(received)? > max_age_ms {
            return None;
        }
        let book = self.tracker.depth();
        let convert = |(price, size): pm_types::BookLevel| {
            (
                fixed(u64::from(price.pips()), 10_000, 4),
                fixed(size.micros().unsigned_abs(), 1_000_000, 6),
            )
        };
        Some(json!({
            "token": self.token, "sequence": self.sequence,
            "received_at": fixed(received, 1_000, 3), "event_ts": book.timestamp_ms(),
            "bids": book.bids().map(convert).collect::<Vec<_>>(),
            "asks": book.asks().map(convert).collect::<Vec<_>>(),
        }))
    }
}

struct Window {
    epoch: u64,
    head: Option<Arc<Mutex<crate::ConnectionStatus>>>,
    market: Value,
    books: [OutcomeBook; 2],
}

struct State {
    revision: u64,
    published_at: Instant,
    windows: BTreeMap<String, Window>,
}

struct Hub {
    state: Mutex<State>,
    updated: Condvar,
    execution_updated: Condvar,
}

impl Hub {
    fn new() -> Result<Self> {
        Ok(Self {
            state: Mutex::new(State {
                revision: now_ms()?.saturating_mul(1_000),
                published_at: Instant::now(),
                windows: BTreeMap::new(),
            }),
            updated: Condvar::new(),
            execution_updated: Condvar::new(),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| Error::Transport("Paper feed state"))
    }

    fn publish(&self, state: &mut State) {
        self.execution_updated.notify_all();
        state.revision = state.revision.saturating_add(1);
        if state.published_at.elapsed() >= Duration::from_millis(50) {
            state.published_at = Instant::now();
            self.updated.notify_all();
        }
    }

    fn wait(&self, revision: i64, timeout: f64) -> Result<MutexGuard<'_, State>> {
        if revision < -1 || !(0.0..=1.0).contains(&timeout) {
            return Err(Error::Field("Paper feed wait"));
        }
        let (state, _) = self
            .updated
            .wait_timeout_while(self.lock()?, Duration::from_secs_f64(timeout), |state| {
                Some(state.revision) == u64::try_from(revision).ok()
            })
            .map_err(|_| Error::Transport("Paper feed wait"))?;
        Ok(state)
    }

    fn handle(&self, request: Request) -> Result<Value> {
        match request {
            Request::WvmPair {
                up_token,
                down_token,
                after,
            } => self.execution_pair(&up_token, &down_token, after),
            Request::WvmHead {
                up_token,
                down_token,
                cursor,
            } => {
                let state = self.lock()?;
                Ok(json!(execution::current(
                    &state,
                    &up_token,
                    &down_token,
                    true
                )
                .is_some_and(|(_, key)| key == cursor)))
            }
            Request::Cache => {
                let state = self.lock()?;
                Ok(Value::Object(
                    state
                        .windows
                        .iter()
                        .map(|(key, window)| (key.clone(), window.market.clone()))
                        .collect(),
                ))
            }
            Request::WaitForUpdate { revision, timeout } => {
                Ok(json!(self.wait(revision, timeout)?.revision))
            }
            Request::Book { token } => Ok(json!(self
                .lock()?
                .book(&token)
                .and_then(|book| book.book(now_ms().ok()?)))),
            Request::Depth {
                token,
                now,
                max_age,
            } => {
                let max_age_ms = crate::manager::decimal(&max_age, 3)?;
                if max_age_ms > DEPTH_MS {
                    return Err(Error::Field("Paper feed depth age"));
                }
                let now = now
                    .as_ref()
                    .map_or_else(now_ms, |stamp| crate::manager::decimal(stamp, 3))?;
                let depth = self
                    .lock()?
                    .book(&token)
                    .and_then(|book| book.depth(now, max_age_ms));
                Ok(json!(depth))
            }
            Request::BookPair {
                up_token,
                down_token,
            } => {
                let state = self.lock()?;
                Ok(json!(state.pair(&up_token, &down_token, now_ms()?)))
            }
            Request::WaitBookPair {
                up_token,
                down_token,
                revision,
                timeout,
            } => {
                let state = self.wait(revision, timeout)?;
                if Some(state.revision) == u64::try_from(revision).ok() {
                    return Ok(Value::Null);
                }
                Ok(
                    json!({"revision":state.revision, "books":state.pair(&up_token, &down_token, now_ms()?)}),
                )
            }
            Request::BookAskHistory {
                up_token,
                down_token,
                decision_ns,
            } => {
                let at = decision_ns / 1_000_000;
                let age = now_ms()?.checked_sub(at);
                let earliest = at
                    .checked_sub(2_000)
                    .ok_or(Error::Field("Paper feed ask time"))?;
                if age.is_none_or(|age| age > 1_500) {
                    return Err(Error::Field("Paper feed ask time"));
                }
                let state = self.lock()?;
                let history = [&up_token, &down_token].map(|token| {
                    state.book(token).map_or([None; 3], |book| {
                        book.history.samples_at(earliest).map(|sample| {
                            sample.map(|ask| (ask.received_ms, ask.price_pips, ask.size_micros))
                        })
                    })
                });
                Ok(json!(history))
            }
        }
    }
}

impl State {
    fn book(&self, token: &str) -> Option<&OutcomeBook> {
        self.windows
            .values()
            .flat_map(|window| &window.books)
            .find(|book| book.token == token)
    }

    fn pair(&self, up: &str, down: &str, now: u64) -> [Option<Value>; 2] {
        [up, down].map(|token| self.book(token).and_then(|book| book.book(now)))
    }
}

fn market_window(
    series: ManagerSeries,
    start: u64,
    endpoint: &str,
    metadata: gamma::WindowMetadata,
) -> Result<(String, Window, StreamConfig, [InstrumentId; 2])> {
    let market = metadata.market;
    let [first, second] = market.instruments.map(InstrumentId::new);
    let first = first.map_err(|_| Error::Field("Paper feed token"))?;
    let second = second.map_err(|_| Error::Field("Paper feed token"))?;
    let instruments = match market.labels.each_ref().map(String::as_str) {
        ["Up", "Down"] => [first, second],
        ["Down", "Up"] => [second, first],
        _ => return Err(Error::Field("Paper feed outcomes")),
    };
    let config = StreamConfig {
        version: 1,
        endpoint: endpoint.into(),
        condition_id: format!("0x{}", hex::encode(market.condition)),
        proxy: None,
    };
    let make_book = |instrument: InstrumentId| -> Result<OutcomeBook> {
        let token = instrument
            .write_decimal(&mut [0; 78])
            .map_err(|_| Error::Field("Paper feed token"))?
            .to_owned();
        let mut binding = config.binding(instrument)?;
        binding.version = 2;
        Ok(OutcomeBook {
            token,
            tracker: BookTracker::new(binding)?,
            received_ms: None,
            received_ns: None,
            execution_cursor: 0,
            sequence: 0,
            history: AskHistory::default(),
        })
    };
    let [up, down] = instruments;
    let books = [make_book(up)?, make_book(down)?];
    let [up, down] = &books;
    let fee = metadata.fee.map(|fee| {
        json!({
            "rate": fixed(u64::from(fee.rate_ppm), 1_000_000, 6), "exponent": fee.exponent,
            "takerOnly": fee.taker_only,
        })
    });
    let row = json!({
        "slug": market.slug, "condition_id": config.condition_id,
        "tokens": {"Up": up.token, "Down": down.token},
        "tick": fixed(u64::from(market.tick_pips), 10_000, 4),
        "min_order_size": fixed(market.minimum_micros.unsigned_abs(), 1_000_000, 6),
        "fee_schedule": fee, "description": metadata.description,
        "resolution_source": metadata.resolution_source,
    });
    Ok((
        format!("{}/{start}", series.name()),
        Window {
            market: row,
            books,
            epoch: u64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| Error::Field("Manager epoch"))?
                    .as_nanos(),
            )
            .map_err(|_| Error::Field("Manager epoch"))?,
            head: None,
        },
        config,
        instruments,
    ))
}

fn drain_books(hub: &Hub, key: &str, stream: &MarketStream, end_s: u64) -> Result<()> {
    let mut fenced = None;
    let mut pending = None;
    let mut last_warning = None;
    loop {
        let delivery = match pending.take() {
            Some(delivery) => Some(delivery),
            None => stream.take_btc5()?.0,
        };
        let mut frames = Vec::new();
        if let Some(delivery) = delivery {
            let event = delivery.event;
            let changes = event.is_price_change();
            frames.push(event);
            if changes {
                while frames.len() < 32 {
                    let Some(delivery) = stream.take_btc5()?.0 else {
                        break;
                    };
                    if frames
                        .last()
                        .is_some_and(|last| last.continues_price_change(&delivery.event))
                    {
                        frames.push(delivery.event);
                    } else {
                        pending = Some(delivery);
                        break;
                    }
                }
            }
        }
        let status = stream.status()?;
        let now = now_ms()?;
        if now / 1_000 >= end_s {
            return Ok(());
        }
        if !status.online {
            let mut state = hub.lock()?;
            if let Some(window) = state.windows.get_mut(key) {
                let mut changed = false;
                for book in &mut window.books {
                    changed |= book.invalidate(now);
                }
                if changed {
                    hub.publish(&mut state);
                }
            }
        }
        let Some(event) = frames.last() else {
            thread::park_timeout(Duration::from_millis(50));
            continue;
        };
        if status.generation != event.generation()
            || (!status.online && matches!(event, StreamEvent::Frame { .. }))
        {
            continue;
        }
        if fenced == Some(event.generation()) {
            continue;
        }
        let mut state = hub.lock()?;
        let Some(window) = state.windows.get_mut(key) else {
            return Err(Error::Transport("Paper feed window removed"));
        };
        let mut changed = false;
        let stale = frames.first().is_some_and(|frame| {
            matches!(frame, StreamEvent::Frame { received_ns, .. }
            if now.checked_sub(received_ns / 1_000_000).is_none_or(|age| age > DEPTH_MS))
        });
        let mut fault = stale.then_some(Error::Field("Paper feed queued frame too old"));
        if fault.is_none() {
            for book in &mut window.books {
                match book.apply(&frames, now) {
                    Ok(updated) => changed |= updated,
                    Err(error) => fault = Some(error),
                }
            }
        }
        if let Some(error) = &fault {
            if last_warning.is_none_or(|last: Instant| last.elapsed() >= Duration::from_secs(5)) {
                eprintln!("PAPER FEED | {key} | resnapshot | {error}");
                last_warning = Some(Instant::now());
            }
            for book in &mut window.books {
                changed |= book.invalidate(now);
            }
            fenced = Some(event.generation());
        }
        if changed {
            hub.publish(&mut state);
        }
        drop(state);
        if fault.is_some() {
            stream.resnapshot(event.generation())?;
        }
    }
}

fn start_window(
    hub: Arc<Hub>,
    series: ManagerSeries,
    start: u64,
) -> Result<Option<JoinHandle<()>>> {
    let slug = format!("{}-updown-5m-{start}", series.asset());
    let Some(metadata) = gamma::window(GAMMA, &slug)? else {
        return Ok(None);
    };
    let (key, mut window, config, instruments) = market_window(series, start, MARKET_WS, metadata)?;
    let worker = thread::Builder::new()
        .name(format!("paper-book-{key}"))
        .spawn(move || {
            let run = || -> Result<()> {
                let stream = MarketStream::start_btc5_pair_notifying(
                    &config,
                    instruments,
                    Some(thread::current()),
                )?;
                {
                    let mut state = hub.lock()?;
                    window.head = Some(stream.status.clone());
                    state.windows.insert(key.clone(), window);
                    hub.publish(&mut state);
                }
                eprintln!("PAPER FEED | {key} | subscribed");
                drain_books(
                    &hub,
                    &key,
                    &stream,
                    start.saturating_add(WINDOW_S).saturating_add(RETIRE_S),
                )
            };
            if let Err(error) = run() {
                eprintln!("PAPER FEED | {key} | {error}");
            }
            if let Ok(mut state) = hub.lock() {
                state.windows.remove(&key);
                hub.publish(&mut state);
            }
        })
        .map_err(|_| Error::Transport("Paper feed market worker"))?;
    Ok(Some(worker))
}

fn discover(hub: Arc<Hub>, series: ManagerSeries) {
    let mut active = BTreeMap::new();
    loop {
        if let Ok(now) = now_ms() {
            let now = now / 1_000;
            let current = now
                .checked_div(WINDOW_S)
                .unwrap_or_default()
                .saturating_mul(WINDOW_S);
            active.retain(|_, worker: &mut JoinHandle<()>| !worker.is_finished());
            let next = current.saturating_add(WINDOW_S);
            for start in [current, next] {
                if start <= now.saturating_add(PREWARM_S) && !active.contains_key(&start) {
                    match start_window(Arc::clone(&hub), series, start) {
                        Ok(Some(worker)) => {
                            active.insert(start, worker);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            eprintln!("PAPER FEED | {}/{start} | discovery {error}", series.name())
                        }
                    }
                }
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn serve_conn(hub: &Hub, stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    let mut response = Vec::new();
    loop {
        line.clear();
        stream
            .by_ref()
            .take(REQUEST_LIMIT)
            .read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Ok(());
        }
        let reply = match serde_json::from_slice(&line) {
            Ok(request) => match hub.handle(request) {
                Ok(result) => json!({"result": result}),
                Err(error) => json!({"error": error.to_string()}),
            },
            Err(_) => json!({"error": "Paper feed request"}),
        };
        response.clear();
        serde_json::to_writer(&mut response, &reply)?;
        response.push(b'\n');
        stream.get_mut().write_all(&response)?;
    }
}

pub struct IoOptions<'a> {
    pub state_file: &'a Path,
    pub health_addr: SocketAddr,
}

/// Serve the Paper read protocol. The caller supplies a dedicated socket path.
pub fn serve(
    path: &Path,
    options: Option<IoOptions<'_>>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o660))?;
    let hub = Arc::new(Hub::new()?);
    if let Some(options) = options {
        status::start(Arc::clone(&hub), options)?;
    }
    for series in [ManagerSeries::Btc5, ManagerSeries::Eth5] {
        let hub = Arc::clone(&hub);
        thread::Builder::new()
            .name(format!("paper-discovery-{}", series.name()))
            .spawn(move || discover(hub, series))?;
    }
    eprintln!("PAPER FEED | listening | {}", path.display());
    let clients = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = stream?;
        if clients
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < MAX_CLIENTS).then_some(count.saturating_add(1))
            })
            .is_err()
        {
            continue;
        }
        let hub = Arc::clone(&hub);
        let counter = Arc::clone(&clients);
        if thread::Builder::new()
            .name("paper-client".into())
            .spawn(move || {
                let _ = serve_conn(&hub, stream);
                counter.fetch_sub(1, Ordering::Relaxed);
            })
            .is_err()
        {
            clients.fetch_sub(1, Ordering::Relaxed);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::ManagerFeed;

    #[test]
    fn existing_paper_client_reads_market_and_rejects_disconnected_depth() {
        let hub = Arc::new(Hub::new().unwrap());
        let now = now_ms().unwrap();
        let start = 1_795_879_800;
        let metadata = gamma::decode(
            include_bytes!("../tests/fixtures/gamma-btc-5m.json"),
            GAMMA,
            "btc-updown-5m-1795879800",
        )
        .unwrap();
        let (key, mut window, config, _) =
            market_window(ManagerSeries::Btc5, start, MARKET_WS, metadata).unwrap();
        let [up, down] = &window.books;
        let up_token = up.token.clone();
        let down_token = down.token.clone();
        let connect = StreamEvent::Connected { generation: 1 };
        let snapshot = StreamEvent::Frame {
            generation: 1,
            sequence: 1,
            received_ns: now.saturating_mul(1_000_000),
            text: json!({
                "event_type": "book", "asset_id": up_token, "market": config.condition_id,
                "timestamp": now.to_string(), "bids":[{"price":"0.41","size":"6"}],
                "asks":[{"price":"0.43","size":"12.45"}],
            })
            .to_string(),
        };
        let [up, down] = &mut window.books;
        for book in [up, down] {
            book.apply(std::slice::from_ref(&connect), now).unwrap();
            book.apply(std::slice::from_ref(&snapshot), now).unwrap();
        }
        hub.lock().unwrap().windows.insert(key.clone(), window);

        let path =
            std::env::temp_dir().join(format!("pm-feed-test-{}-{now}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server_hub = Arc::clone(&hub);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve_conn(&server_hub, stream).unwrap();
        });
        let mut feed = ManagerFeed::new(&path);
        let revision = feed.wait_for_update(None, 0).unwrap();
        let market = feed.market(ManagerSeries::Btc5, start).unwrap().unwrap();
        assert_eq!(market.up_token, up_token);
        assert_eq!(market.down_token, down_token);
        assert_eq!(market.fee_rate_ppm, Some(50_000));
        assert_eq!(market.tick_pips, 10);
        let (up, down) = feed.book_pair(&up_token, &down_token).unwrap();
        let up = up.unwrap();
        assert_eq!(up.ask_pips, Some(4_300));
        assert_eq!(up.ask_size_micros, Some(12_450_000));
        assert!(down.is_none());
        assert!(feed.depth(&up_token, now).unwrap().is_some());
        assert!(feed
            .depth(&up_token, now.saturating_add(2_001))
            .unwrap()
            .is_none());

        {
            let mut state = hub.lock().unwrap();
            let window = state.windows.get_mut(&key).unwrap();
            let gap = StreamEvent::Gap {
                generation: 1,
                reason: "stream-closed".into(),
            };
            for book in &mut window.books {
                book.apply(std::slice::from_ref(&gap), now.saturating_add(1))
                    .unwrap();
            }
            hub.publish(&mut state);
        }
        let after = feed
            .wait_book_pair(&up_token, &down_token, Some(revision), 0)
            .unwrap()
            .unwrap();
        assert!(after.up.is_none() && after.down.is_none());
        assert!(feed.depth(&up_token, now).unwrap().is_none());
        drop(feed);
        server.join().unwrap();
        fs::remove_file(path).unwrap();
    }
}
