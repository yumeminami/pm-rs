//! The raw queue belongs to the book builder. The account owner only samples
//! the newest validated pair; pausing the owner cannot fill the raw queue.
use super::*;
use crate::{BookBinding, BookTracker, DepthImage, MarketFact, PairDepth};
use std::sync::mpsc::RecvTimeoutError;

#[derive(Clone, Debug, Default, Serialize)]
pub struct PairReaderStats {
    pub generation: u64,
    pub folded_frames: u64,
    pub owner_samples: u64,
    pub max_dequeue_ms: u64,
    pub dequeued_over_250ms: u64,
    pub dequeued_over_2s: u64,
    pub resets_requested: u64,
    pub recovery_waits: u64,
    pub backlog_resets: u64,
    pub last_recovery_fault: Option<&'static str>,
    pub last_reset_reason: Option<&'static str>,
}
#[cfg(unix)]
#[path = "manager_pair_reader.rs"]
mod manager_pair_reader;
const MAX_EXECUTABLE_DEPTH_AGE_MS: u64 = 250;

struct Fold {
    books: [BookTracker; 2],
    receipts: [u64; 2],
    changed: bool,
    fenced: bool,
    recover_by: [Option<Instant>; 2],
    oldest_snapshot: [Option<u64>; 2],
    stats: PairReaderStats,
}

impl Fold {
    fn new([a, b]: [BookBinding; 2]) -> Result<Self> {
        Ok(Self {
            books: [BookTracker::new(a)?, BookTracker::new(b)?],
            receipts: [0; 2],
            changed: false,
            fenced: true,
            recover_by: [None; 2],
            oldest_snapshot: [None; 2],
            stats: Default::default(),
        })
    }

    fn apply(&mut self, events: Vec<Delivery>, now_ms: u64) -> Result<()> {
        let mut events = events.into_iter().map(|delivery| delivery.event).peekable();
        let mut group = Vec::new();
        while let Some(first) = events.next() {
            group.clear();
            group.push(first);
            while let Some(event) = events.next_if(|next| {
                group
                    .last()
                    .is_some_and(|last| last.continues_price_change(next))
            }) {
                group.push(event);
            }
            let Some(first) = group.first() else {
                continue;
            };
            if let StreamEvent::Connected { generation } = first {
                self.stats.generation = *generation;
                self.fenced = false;
                self.receipts = [0; 2];
                self.recover_by = [Instant::now().checked_add(Duration::from_secs(2)); 2];
                self.oldest_snapshot = [None; 2];
                self.changed = false;
            }
            if self.fenced {
                continue;
            }
            if matches!(first, StreamEvent::Gap { .. }) {
                self.fenced = true;
                return Ok(());
            }
            let received = match group.last() {
                Some(StreamEvent::Frame { received_ns, .. }) => *received_ns,
                _ => 0,
            };
            let legs = self
                .books
                .iter_mut()
                .zip(&mut self.receipts)
                .zip(self.recover_by.iter_mut().zip(&mut self.oldest_snapshot));
            for ((book, receipt), (recover_by, oldest_snapshot)) in legs {
                let previous = book.depth().timestamp_ms();
                let (facts, fault) = if !first.is_price_change() {
                    book.apply_diagnosed(first)?
                } else {
                    book.apply_change_group(&group)?
                };
                if let Some(reason) = fault {
                    if matches!(
                        reason,
                        "depth crossed"
                            | "depth timestamp regression"
                            | "stream best price mismatch"
                            | "depth snapshot required"
                    ) {
                        if recover_by.is_none() {
                            self.stats.recovery_waits = self.stats.recovery_waits.saturating_add(1);
                            self.stats.last_recovery_fault = Some(reason);
                            *recover_by = Instant::now().checked_add(Duration::from_millis(150));
                        }
                        if let Some(previous) = previous {
                            *oldest_snapshot = Some(previous);
                        }
                        continue;
                    }
                    return Err(Error::Field(reason));
                }
                if book.ready() {
                    if let Some(floor) = oldest_snapshot.take() {
                        crate::require(
                            book.depth().timestamp_ms().is_some_and(|at| at >= floor),
                            "recovery snapshot regressed",
                        )?;
                    }
                    *recover_by = None;
                }
                for fact in facts {
                    let stamp = match fact {
                        MarketFact::Snapshot { at, .. } | MarketFact::Changes { at, .. } => {
                            *receipt = received;
                            self.changed = true;
                            at
                        }
                        MarketFact::Tick { at, .. } => {
                            self.changed = true;
                            at
                        }
                        MarketFact::Trade { at, .. } => at,
                    };
                    crate::require(stamp <= now_ms, "paired venue event ahead")?;
                }
            }
            self.stats.folded_frames = self
                .stats
                .folded_frames
                .saturating_add(u64::try_from(group.len()).unwrap_or(u64::MAX));
        }
        Ok(())
    }

    fn check_deadline(&mut self, control: &SyncSender<Control>) {
        if !self.fenced
            && self
                .recover_by
                .iter()
                .flatten()
                .any(|deadline| Instant::now() >= *deadline)
        {
            self.fenced = true;
            self.stats.resets_requested = self.stats.resets_requested.saturating_add(1);
            self.stats.last_reset_reason = Some("snapshot-timeout");
            let _ = control.try_send(Control::Reset(self.books[0].generation()));
        }
    }

    fn available(&self, generation: u64) -> bool {
        !self.fenced
            && self
                .books
                .iter()
                .all(|b| b.generation() == generation && b.ready())
    }

    fn take(&mut self, generation: u64) -> Option<PairDepth> {
        if !self.changed || !self.available(generation) {
            return None;
        }
        let image = |b: &BookTracker, received_ns| {
            let depth = b.depth();
            DepthImage {
                binding: b.binding.clone(),
                source_ms: depth.timestamp_ms().unwrap_or(0),
                received_ns,
                tick_pips: b.tick_pips(),
                bids: depth.bids().map(|(p, q)| (p.pips(), q.micros())).collect(),
                asks: depth.asks().map(|(p, q)| (p.pips(), q.micros())).collect(),
            }
        };
        let legs = [
            image(&self.books[0], self.receipts[0]),
            image(&self.books[1], self.receipts[1]),
        ];
        self.changed = false;
        Some(PairDepth {
            generation,
            sequence: self.books[0].cursor(),
            legs,
        })
    }
}

#[derive(Default)]
struct Publication {
    #[cfg(unix)]
    manager: Option<(Arc<manager_pair_reader::Verifier>, [u64; 3])>,
    latest: Option<Arc<PairDepth>>,
    sampled: Option<(u64, u64)>,
    applied: u64,
    stats: PairReaderStats,
}
impl Publication {
    fn update(&mut self, fold: &Fold, image: Option<Arc<PairDepth>>) {
        let samples = self.stats.owner_samples;
        self.stats = fold.stats.clone();
        self.stats.owner_samples = samples;
        self.applied = fold.books[0].cursor();
        if !fold.available(fold.stats.generation) {
            self.latest = None;
        } else if image.is_some() {
            self.latest = image;
        }
    }
    fn sample(&mut self, generation: u64) -> Option<Arc<PairDepth>> {
        let image = self.latest.as_ref()?;
        let version = (image.generation, image.sequence);
        if version.0 != generation || self.sampled == Some(version) {
            return None;
        }
        self.sampled = Some(version);
        self.stats.owner_samples = self.stats.owner_samples.saturating_add(1);
        Some(image.clone())
    }
}
pub(super) struct PairReader {
    view: Arc<Mutex<Publication>>,
    pub(super) worker: Option<JoinHandle<()>>,
}

impl PairReader {
    pub(super) fn available(&self, generation: u64) -> bool {
        self.view.lock().is_ok_and(|p| {
            p.latest
                .as_ref()
                .is_some_and(|v| v.generation == generation)
        })
    }
    fn start(
        bindings: [BookBinding; 2],
        raw: Receiver<Delivery>,
        control: SyncSender<Control>,
        status: Arc<Mutex<ConnectionStatus>>,
        wake: Option<std::thread::Thread>,
        stop: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self> {
        let mut f = Fold::new(bindings)?;
        let view = Arc::new(Mutex::new(Publication::default()));
        let output = view.clone();
        let worker = std::thread::Builder::new()
            .name("pm-pair-depth".into())
            .spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let first = match raw.recv_timeout(WAIT) {
                        Ok(v) => v,
                        Err(RecvTimeoutError::Timeout) => {
                            f.check_deadline(&control);
                            if f.fenced {
                                if let Ok(mut p) = output.lock() {
                                    p.update(&f, None);
                                }
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    let mut batch = Vec::with_capacity(32);
                    batch.push(first);
                    batch.extend(raw.try_iter().take(31));
                    let Ok(link) = status.lock().map(|s| s.clone()) else {
                        break;
                    };
                    batch.retain(|d| link.online && d.event.generation() == link.generation);
                    if batch.is_empty() {
                        continue;
                    }
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|t| u64::try_from(t.as_millis()).unwrap_or(u64::MAX))
                        .unwrap_or(0);
                    let dequeued = Instant::now();
                    let mut expired = false;
                    for event in &batch {
                        let age = u64::try_from(
                            dequeued
                                .saturating_duration_since(event.received)
                                .as_millis(),
                        )
                        .unwrap_or(u64::MAX);
                        expired |= age > MAX_EXECUTABLE_DEPTH_AGE_MS;
                        f.stats.max_dequeue_ms = f.stats.max_dequeue_ms.max(age);
                        f.stats.dequeued_over_250ms = f
                            .stats
                            .dequeued_over_250ms
                            .saturating_add(u64::from(age > 250));
                        f.stats.dequeued_over_2s = f
                            .stats
                            .dequeued_over_2s
                            .saturating_add(u64::from(age > 2000));
                    }
                    // The unconsumed deltas predate the execution lease. Fence once
                    // and rebuild both outcomes from the next wire generation.
                    let failure = if expired {
                        if !f.fenced || f.stats.generation != link.generation {
                            f.stats.backlog_resets = f.stats.backlog_resets.saturating_add(1);
                            f.stats.generation = link.generation;
                            Err(Error::Field("local-fold-backlog"))
                        } else {
                            Ok(())
                        }
                    } else {
                        f.apply(batch, now)
                    };
                    if let Err(Error::Field(reason) | Error::Transport(reason)) = failure {
                        f.stats.resets_requested = f.stats.resets_requested.saturating_add(1);
                        f.stats.last_reset_reason = Some(reason);
                        f.fenced = true;
                        let _ = control.try_send(Control::Reset(link.generation));
                    }
                    f.check_deadline(&control);
                    let image = f.take(link.generation).map(Arc::new);
                    let Ok(mut p) = output.lock() else { break };
                    p.update(&f, image);
                    drop(p);
                    if let Some(thread) = &wake {
                        thread.unpark();
                    }
                }
            })
            .map_err(|_| Error::Transport("paired depth worker"))?;
        Ok(Self {
            view,
            worker: Some(worker),
        })
    }
}

impl MarketStream {
    pub fn start_wvm_pair(
        config: &StreamConfig,
        instruments: [InstrumentId; 2],
        wake: Option<std::thread::Thread>,
    ) -> Result<Self> {
        crate::require(
            instruments[0] != instruments[1],
            "duplicate stream instrument",
        )?;
        let mut stream =
            Self::start_with_queue(config, &instruments, BTC5_QUEUE * 2, Duration::ZERO, None)?;
        let [a, b] = instruments;
        let mut bindings = [config.binding(a)?, config.binding(b)?];
        for binding in &mut bindings {
            binding.version = 2;
        }
        let raw = std::mem::replace(&mut stream.events, mpsc::channel().1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pair = PairReader::start(
            bindings,
            raw,
            stream
                .requests
                .as_ref()
                .ok_or(Error::Transport("stream stopped"))?
                .clone(),
            stream.status.clone(),
            wake,
            stop.clone(),
        )?;
        stream.latest = Some((pair, stop));
        Ok(stream)
    }

    pub fn samples_pair(&self) -> bool {
        self.latest.is_some()
    }

    /// Recheck the actionable side against the independently advancing book.
    pub fn pair_allows_buy(
        &self,
        generation: u64,
        leg: usize,
        now: u64,
        price: u32,
        qty: i64,
        maker: bool,
    ) -> bool {
        self.buy_lease(generation, leg, price, qty, maker)
            .is_some_and(|lease| lease.check(false, || Some(now)))
    }

    pub fn buy_lease(
        &self,
        generation: u64,
        leg: usize,
        price: u32,
        qty: i64,
        maker: bool,
    ) -> Option<PairBuyLease> {
        let (reader, stopped) = self.latest.as_ref()?;
        Some(PairBuyLease {
            view: reader.view.clone(),
            head: self.status.clone(),
            stopped: stopped.clone(),
            generation,
            leg,
            price,
            qty,
            maker,
        })
    }

    /// Inspect the newest complete depth without advancing the account reader's cursor.
    pub fn peek_pair_depth(&self) -> Result<Option<Arc<PairDepth>>> {
        let Some((pair, _)) = &self.latest else {
            return Ok(None);
        };
        let p = pair
            .view
            .lock()
            .map_err(|_| Error::Transport("paired depth publication"))?;
        let head = self
            .status
            .lock()
            .map_err(|_| Error::Transport("stream status"))?;
        Ok(p.latest
            .as_ref()
            .filter(|image| {
                head.online
                    && image.generation == head.generation
                    && p.sampled != Some((image.generation, image.sequence))
            })
            .cloned())
    }

    pub fn take_pair_depth(&self) -> Result<Option<PairDepth>> {
        let Some((pair, _)) = &self.latest else {
            return Ok(None);
        };
        let mut p = pair
            .view
            .lock()
            .map_err(|_| Error::Transport("paired depth publication"))?;
        let head = self
            .status
            .lock()
            .map_err(|_| Error::Transport("stream status"))?;
        let image = head.online.then(|| p.sample(head.generation)).flatten();
        drop(head);
        drop(p);
        Ok(image.map(Arc::unwrap_or_clone))
    }

    pub fn pair_counters(&self) -> Option<PairReaderStats> {
        let f = self.latest.as_ref()?.0.view.lock().ok()?;
        Some(f.stats.clone())
    }
}

/// Read-only capability bound to one market subscription and one order's terms.
#[derive(Clone)]
pub struct PairBuyLease {
    view: Arc<Mutex<Publication>>,
    head: Arc<Mutex<ConnectionStatus>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    generation: u64,
    leg: usize,
    price: u32,
    qty: i64,
    maker: bool,
}
fn current_ms() -> Option<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()
}
impl PairBuyLease {
    pub fn allows_current(&self) -> bool {
        #[cfg(unix)]
        let proof = {
            let Ok(p) = self.view.lock() else {
                return false;
            };
            p.manager.clone()
        };
        #[cfg(unix)]
        if let Some((remote, cursor)) = proof {
            if !remote.current(cursor) {
                return false;
            }
            return self.check_version(true, Some(cursor), current_ms);
        }
        self.check(true, current_ms)
    }
    fn check(&self, require_head: bool, clock: impl FnOnce() -> Option<u64>) -> bool {
        self.check_version(require_head, None, clock)
    }
    fn check_version(
        &self,
        require_head: bool,
        cursor: Option<[u64; 3]>,
        clock: impl FnOnce() -> Option<u64>,
    ) -> bool {
        let Ok(p) = self.view.lock() else {
            return false;
        };
        #[cfg(unix)]
        if require_head && p.manager.as_ref().map(|(_, key)| *key) != cursor {
            return false;
        }
        let Ok(head) = self.head.lock() else {
            return false;
        };
        let Some(now) = clock() else {
            return false;
        };
        let Some(view) = &p.latest else {
            return false;
        };
        if self.stopped.load(std::sync::atomic::Ordering::Acquire)
            || !head.online
            || head.generation != self.generation
            || view.generation != self.generation
            || (require_head && head.seen != p.applied)
        {
            return false;
        }
        let Some(book) = view.legs.get(self.leg) else {
            return false;
        };
        let source = book.source_ms;
        let received = book.received_ns / 1_000_000;
        if source.max(received) > now
            || now.saturating_sub(source.min(received)) > MAX_EXECUTABLE_DEPTH_AGE_MS
        {
            return false;
        }
        if self.maker {
            book.asks.first().is_some_and(|(p, _)| self.price < *p)
        } else {
            book.asks
                .iter()
                .take_while(|(p, _)| *p <= self.price)
                .try_fold(0_i64, |sum, (_, q)| sum.checked_add(*q))
                .is_some_and(|available| self.qty > 0 && available >= self.qty)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn config(endpoint: String) -> StreamConfig {
        StreamConfig {
            version: 1,
            endpoint,
            condition_id: format!("0x{}", "03".repeat(32)),
            proxy: None,
        }
    }
    fn ids() -> [InstrumentId; 2] {
        ["1234", "9999"].map(|s| InstrumentId::from_decimal_str(s).unwrap())
    }
    fn snapshot(asset: &str, at: u64) -> String {
        serde_json::json!({"event_type":"book","market":format!("0x{}","03".repeat(32)),
            "asset_id":asset,"timestamp":at.to_string(),"hash":"book","bids":[{"price":"0.42","size":"2"}],
            "asks":[{"price":"0.46","size":"7"}]}).to_string()
    }
    fn delta(at: u64, size: u64) -> String {
        serde_json::json!({"event_type":"price_change","market":format!("0x{}","03".repeat(32)),
            "timestamp":at.to_string(),"price_changes":[{"asset_id":"1234","price":"0.46","side":"SELL","size":size.to_string(),"best_bid":"0.42","best_ask":"0.46"}]}).to_string()
    }
    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }
    #[test]
    fn paused_owner_resumes_at_latest_depth_across_ten_queue_capacities() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}/ws/market", listener.local_addr().unwrap());
        let (resume, paused) = mpsc::channel();
        let (first, started) = mpsc::channel();
        let (stop, exit) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut ws =
                tokio_tungstenite::tungstenite::accept(listener.accept().unwrap().0).unwrap();
            ws.read().unwrap();
            for asset in ["1234", "9999"] {
                ws.send(Message::Text(snapshot(asset, now()).into()))
                    .unwrap();
            }
            first.send(()).unwrap();
            for size in 1..=5120 {
                ws.send(Message::Text(delta(now(), size).into())).unwrap();
                if size % 32 == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            paused.recv_timeout(Duration::from_secs(10)).unwrap();
            ws.send(Message::Text(delta(now(), 5121).into())).unwrap();
            exit.recv_timeout(Duration::from_secs(10)).unwrap();
        });
        let stream =
            MarketStream::start_wvm_pair(&config(endpoint), ids(), Some(std::thread::current()))
                .unwrap();
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(2100));
        resume.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while stream.pair_counters().unwrap().folded_frames < 5124 {
            assert!(
                Instant::now() < deadline,
                "book builder did not reach the last frame"
            );
            std::thread::park_timeout(Duration::from_millis(5));
        }
        let stats = stream.pair_counters().unwrap();
        assert_eq!(
            (
                stats.folded_frames,
                stats.owner_samples,
                stats.resets_requested
            ),
            (5124, 0, 0)
        );
        let preview = stream.peek_pair_depth().unwrap().unwrap();
        assert_eq!(
            stream.peek_pair_depth().unwrap().as_deref(),
            Some(preview.as_ref())
        );
        assert_eq!(stream.pair_counters().unwrap().owner_samples, 0);
        let sample = stream.take_pair_depth().unwrap().unwrap();
        assert_eq!(preview.as_ref(), &sample);
        assert!(stream.peek_pair_depth().unwrap().is_none());
        assert_eq!((sample.generation, sample.sequence), (1, 5123));
        assert_eq!(sample.legs[0].asks, vec![(4600, 5_121_000_000)]);
        assert!(sample.legs[0].source_ms >= sample.legs[1].source_ms + 2000);
        assert!(stream.pair_allows_buy(1, 0, now(), 4600, 5_121_000_000, false));
        assert!(!stream.pair_allows_buy(1, 0, now(), 4600, 1, true));
        assert!(!stream.pair_allows_buy(1, 1, now(), 4500, 1, true));
        assert!(stream.take_pair_depth().unwrap().is_none());
        stop.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn worker_invalidates_the_published_pair_before_requesting_a_new_generation() {
        let c = config("ws://127.0.0.1:1234/ws/market".into());
        let (wire, received) = mpsc::sync_channel(16);
        let (control, resets) = mpsc::sync_channel(1);
        let link = Arc::new(Mutex::new(ConnectionStatus {
            seen: 0,
            generation: 1,
            online: true,
            fault: None,
        }));
        let stop = Arc::new(std::sync::atomic::AtomicBool::default());
        let mut pair = PairReader::start(
            ids().map(|id| c.binding(id).unwrap()),
            received,
            control,
            link.clone(),
            None,
            stop.clone(),
        )
        .unwrap();
        let send = |event| {
            wire.send(Delivery {
                event,
                received: Instant::now(),
            })
            .unwrap()
        };
        let frame = |generation, sequence, asset| StreamEvent::Frame {
            generation,
            sequence,
            received_ns: now() * 1_000_000,
            text: snapshot(asset, now()),
        };
        send(StreamEvent::Connected { generation: 1 });
        send(frame(1, 1, "1234"));
        send(frame(1, 2, "9999"));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !pair.available(1) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let lease = PairBuyLease {
            view: pair.view.clone(),
            head: link.clone(),
            stopped: stop.clone(),
            generation: 1,
            leg: 0,
            price: 4600,
            qty: 1,
            maker: false,
        };
        link.lock().unwrap().seen = 2;
        assert!(lease.allows_current());
        link.lock().unwrap().seen = 3;
        assert!(!lease.allows_current());
        send(frame(1, 4, "1234"));
        assert!(matches!(
            resets.recv_timeout(Duration::from_secs(2)),
            Ok(Control::Reset(1))
        ));
        while pair.available(1) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(pair.view.lock().unwrap().sample(1).is_none());
        link.lock().unwrap().generation = 2;
        send(StreamEvent::Connected { generation: 2 });
        send(frame(2, 1, "1234"));
        assert!(!pair.available(2));
        send(frame(2, 2, "9999"));
        while !pair.available(2) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        wire.send(Delivery {
            event: frame(2, 3, "1234"),
            received: Instant::now() - Duration::from_millis(300),
        })
        .unwrap();
        assert!(matches!(
            resets.recv_timeout(Duration::from_secs(2)),
            Ok(Control::Reset(2))
        ));
        while pair.available(2) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(pair.view.lock().unwrap().stats.backlog_resets, 1);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        drop(wire);
        pair.worker.take().unwrap().join().unwrap();
    }

    #[test]
    fn gaps_fence_the_pair_and_reconnect_needs_two_new_snapshots() {
        let c = config("ws://127.0.0.1:1234/ws/market".into());
        let mut f = Fold::new(ids().map(|id| c.binding(id).unwrap())).unwrap();
        let apply = |f: &mut Fold, event| {
            f.apply(
                vec![Delivery {
                    received: Instant::now(),
                    event,
                }],
                1000,
            )
        };
        let frame = |generation, sequence, text| StreamEvent::Frame {
            generation,
            sequence,
            text,
            received_ns: 1_000_000_000,
        };
        apply(&mut f, StreamEvent::Connected { generation: 1 }).unwrap();
        apply(&mut f, frame(1, 1, snapshot("1234", 1000))).unwrap();
        assert!(f.take(1).is_none());
        apply(&mut f, frame(1, 2, snapshot("9999", 1000))).unwrap();
        let sample = f.take(1).unwrap();
        let copy: PairDepth =
            serde_json::from_slice(&serde_json::to_vec(&sample).unwrap()).unwrap();
        let mut book = BookTracker::new(copy.legs[0].binding.clone()).unwrap();
        book.install_depth_image(&copy.legs[0], copy.generation, copy.sequence)
            .unwrap();
        assert!(book
            .install_depth_image(&copy.legs[0], copy.generation, copy.sequence)
            .is_err());
        assert!(book
            .install_depth_image(&copy.legs[1], copy.generation, copy.sequence + 1)
            .is_err());
        assert!(apply(&mut f, frame(1, 4, delta(1000, 9))).is_err());
        apply(
            &mut f,
            StreamEvent::Gap {
                generation: 1,
                reason: "stream-gap".into(),
            },
        )
        .unwrap();
        assert!(!f.available(1));
        apply(&mut f, StreamEvent::Connected { generation: 2 }).unwrap();
        apply(&mut f, frame(2, 1, snapshot("9999", 1000))).unwrap();
        assert!(!f.available(2));
        apply(&mut f, frame(2, 2, snapshot("1234", 1000))).unwrap();
        assert!(f.available(2));
    }
}
