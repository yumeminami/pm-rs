//! Public reference reader. Its bounded deliveries carry no account authority.
use crate::{automation::streams::Input, strategy_runtime::source_binding::Link, Error, Result};
use pm_feeds::{BinanceHistory, BinancePoint, BinanceSymbol};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(super) struct Reader {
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

impl Reader {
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

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.thread.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
