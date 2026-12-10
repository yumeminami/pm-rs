//! Public reference reader. Its bounded deliveries carry no account authority.
use crate::{automation::streams::Input, strategy_runtime::source_binding::Link, Error, Result};
use pm_feeds::{BinanceHistory, BinanceKlineStream, BinancePoint, BinanceSymbol};
use std::{
    cell::Cell,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct PollReader {
    stop: Arc<AtomicBool>,
    last_close: Arc<AtomicU64>,
    pending: Arc<Mutex<Option<Input>>>,
    thread: Option<JoinHandle<()>>,
}

fn now_ms() -> Result<u64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid("Binance clock"))?;
    u64::try_from(now.as_millis()).map_err(|_| Error::Invalid("Binance time range"))
}

fn points(history: &VecDeque<BinancePoint>) -> Vec<(u64, i64)> {
    history
        .iter()
        .skip(history.len().saturating_sub(420))
        .map(|p| (p.at_ms, p.price_micros))
        .collect()
}

impl PollReader {
    pub(super) fn start() -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let last_close = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(Mutex::new(None));
        let (halt, latest, queue) = (stop.clone(), last_close.clone(), pending.clone());
        let thread = std::thread::Builder::new()
            .name("dual-mm-binance-btc".into())
            .spawn(move || {
                let mut history = BinanceHistory::new(BinanceSymbol::BtcUsdt);
                while !halt.load(Ordering::Relaxed) {
                    let start = Instant::now();
                    if now_ms()
                        .and_then(|now| history.refresh(now).map_err(Error::from))
                        .is_ok_and(|n| n > 0)
                    {
                        if let (Some(newest), Ok(received_ms), Ok(mut output)) =
                            (history.spot().back(), now_ms(), queue.lock())
                        {
                            if !history.twap().is_empty() {
                                *output = Some(Input::BinanceBtc {
                                    generation: 1,
                                    received_ms,
                                    spot: points(history.spot()),
                                    twap: points(history.twap()),
                                });
                                latest.store(newest.at_ms, Ordering::Release);
                            }
                        }
                    }
                    std::thread::park_timeout(
                        Duration::from_secs(1).saturating_sub(start.elapsed()),
                    );
                }
            })?;
        Ok(Self {
            stop,
            last_close,
            pending,
            thread: Some(thread),
        })
    }

    pub(super) fn link(&self, now: u64) -> Link {
        let last = self.last_close.load(Ordering::Acquire);
        let online = last > 0 && last <= now && now.saturating_sub(last) <= 2500;
        Link {
            generation: 1,
            online,
            fault: (!online).then(|| "binance-close-stale".into()),
        }
    }

    pub(super) fn take(&self) -> Result<Option<Input>> {
        Ok(self
            .pending
            .lock()
            .map_err(|_| Error::Invalid("BTC5 Binance reader"))?
            .take())
    }
}

impl Drop for PollReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.thread.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

pub(super) struct Reader(Reference);

enum Reference {
    Poll(PollReader),
    WebSocket {
        stream: Arc<BinanceKlineStream>,
        delivered_close: Cell<u64>,
    },
}

impl Reader {
    pub(super) fn start(wake: Option<std::thread::Thread>, proxy: Option<&str>) -> Result<Self> {
        Ok(Self(match (wake, proxy) {
            (Some(wake), proxy) => Reference::WebSocket {
                stream: Arc::new(match proxy {
                    Some(proxy) => BinanceKlineStream::start_notifying_with_proxy(wake, proxy)?,
                    None => BinanceKlineStream::start_notifying(wake)?,
                }),
                delivered_close: Cell::new(0),
            },
            (None, None) => Reference::Poll(PollReader::start()?),
            (None, Some(_)) => return Err(Error::Invalid("Binance proxy requires WebSocket mode")),
        }))
    }

    pub(super) fn websocket(&self) -> Option<(Arc<BinanceKlineStream>, u64)> {
        match &self.0 {
            Reference::WebSocket {
                stream,
                delivered_close,
            } => Some((stream.clone(), delivered_close.get())),
            _ => None,
        }
    }
    pub(super) fn link(&self, now: u64) -> Link {
        match &self.0 {
            Reference::Poll(reader) => reader.link(now),
            Reference::WebSocket { stream, .. } => {
                let online = stream
                    .with_fresh_history(BinanceSymbol::BtcUsdt, now, |_| ())
                    .is_some();
                Link {
                    generation: 1,
                    online,
                    fault: (!online).then(|| "binance-close-stale".into()),
                }
            }
        }
    }

    #[cfg(unix)]
    pub(super) fn peek_unconsumed(&self) -> Result<Option<Input>> {
        match &self.0 {
            Reference::WebSocket {
                stream,
                delivered_close,
            } => Self::websocket_update(stream, &Cell::new(delivered_close.get())),
            Reference::Poll(_) => Ok(None),
        }
    }

    fn websocket_update(
        stream: &BinanceKlineStream,
        delivered_close: &Cell<u64>,
    ) -> Result<Option<Input>> {
        let now = now_ms()?;
        Ok(stream
            .with_fresh_history(BinanceSymbol::BtcUsdt, now, |history| {
                let newest = history.spot().back()?.at_ms;
                if newest <= delivered_close.get() {
                    return None;
                }
                delivered_close.set(newest);
                Some(Input::BinanceBtc {
                    generation: 1,
                    received_ms: now,
                    spot: points(history.spot()),
                    twap: points(history.twap()),
                })
            })
            .flatten())
    }
    pub(super) fn take(&self) -> Result<Option<Input>> {
        match &self.0 {
            Reference::Poll(reader) => reader.take(),
            Reference::WebSocket {
                stream,
                delivered_close,
            } => Self::websocket_update(stream, delivered_close),
        }
    }
}
