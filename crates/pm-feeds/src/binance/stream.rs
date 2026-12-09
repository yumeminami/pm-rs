//! Public closed Binance spot candles for the Paper reference model.
use super::{BinanceHistory, BinancePoint, BinanceSymbol};
use crate::{require, spot_stream, Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ENDPOINT: &str = "wss://data-stream.binance.vision/ws";
const MAX_CLOSE_AGE_MS: u64 = 2_500;

#[derive(Deserialize)]
struct CandleEvent<'a> {
    #[serde(rename = "E")]
    event_ms: u64,
    #[serde(rename = "s")]
    symbol: &'a str,
    #[serde(rename = "k")]
    candle: Candle<'a>,
}

#[derive(Deserialize)]
struct Candle<'a> {
    #[serde(rename = "s")]
    symbol: &'a str,
    #[serde(rename = "i")]
    interval: &'a str,
    #[serde(rename = "t")]
    start_ms: u64,
    #[serde(rename = "T")]
    close_ms: u64,
    #[serde(rename = "c")]
    close: &'a str,
    #[serde(rename = "x")]
    final_candle: bool,
}

enum Frame {
    Subscribed,
    OpenCandle,
    Closed(BinanceSymbol, BinancePoint),
}

fn decode(text: &str, received_ms: u64) -> Result<Frame> {
    let value: Value = serde_json::from_str(text).map_err(|_| Error::Field("Binance WS JSON"))?;
    if value.get("id").and_then(Value::as_u64) == Some(1)
        && value.get("result").is_some_and(Value::is_null)
    {
        return Ok(Frame::Subscribed);
    }
    require(
        value.get("e").and_then(Value::as_str) == Some("kline"),
        "Binance WS event",
    )?;
    let event = CandleEvent::deserialize(&value).map_err(|_| Error::Field("Binance WS kline"))?;
    let candle = event.candle;
    let symbol = match event.symbol {
        "BTCUSDT" => BinanceSymbol::BtcUsdt,
        "ETHUSDT" => BinanceSymbol::EthUsdt,
        _ => return Err(Error::Field("Binance WS symbol")),
    };
    require(
        event.symbol == candle.symbol
            && candle.interval == "1s"
            && candle.start_ms.is_multiple_of(1000)
            && candle.start_ms.checked_add(999) == Some(candle.close_ms),
        "Binance WS kline identity",
    )?;
    if !candle.final_candle {
        return Ok(Frame::OpenCandle);
    }
    require(
        candle.close_ms <= event.event_ms && candle.close_ms <= received_ms,
        "Binance WS future close",
    )?;
    Ok(Frame::Closed(
        symbol,
        BinancePoint {
            at_ms: candle.close_ms,
            price_micros: crate::reference_micros(candle.close)
                .map_err(|_| Error::Field("Binance WS close price"))?,
        },
    ))
}

struct Series {
    history: BinanceHistory,
    received_this_session: bool,
}

impl Series {
    fn new(symbol: BinanceSymbol) -> Self {
        Self {
            history: BinanceHistory::new(symbol),
            received_this_session: false,
        }
    }

    fn append(&mut self, point: BinancePoint) -> Result<()> {
        if let Some(last) = self.history.spot().back() {
            if point.at_ms <= last.at_ms {
                return require(
                    point.at_ms < last.at_ms || *last == point,
                    "Binance WS conflicting close",
                );
            }
        }
        self.history.append(point)?;
        self.received_this_session = true;
        Ok(())
    }

    fn fresh(&self, now_ms: u64) -> bool {
        self.received_this_session
            && self
                .history
                .spot()
                .back()
                .zip(self.history.twap().back())
                .is_some_and(|(spot, twap)| {
                    spot.at_ms == twap.at_ms
                        && spot.at_ms <= now_ms
                        && now_ms.saturating_sub(spot.at_ms) <= MAX_CLOSE_AGE_MS
                })
    }
}

struct Feed {
    series: Mutex<Vec<Series>>,
    stop: AtomicBool,
    wake: Option<thread::Thread>,
}

async fn session(
    address: &spot_stream::Address,
    feed: &Feed,
    include_eth: bool,
    proxy: Option<&crate::stream_proxy::Proxy>,
) -> Result<()> {
    let mut streams = vec!["btcusdt@kline_1s"];
    if include_eth {
        streams.push("ethusdt@kline_1s");
    }
    let subscription = json!({"method":"SUBSCRIBE","params":streams,"id":1});
    let mut socket = tokio::time::timeout(
        Duration::from_secs(4),
        address.subscribe_with_proxy(vec![subscription], proxy),
    )
    .await
    .map_err(|_| Error::Transport("Binance WS connect timeout"))??;
    let mut last_close = Instant::now();
    while !feed.stop.load(Ordering::Relaxed) {
        if let Ok(frame) =
            tokio::time::timeout(Duration::from_millis(250), spot_stream::text(&mut socket)).await
        {
            if let Some(text) = frame? {
                let received_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|time| u64::try_from(time.as_millis()).ok())
                    .ok_or(Error::Field("Binance WS receipt time"))?;
                match decode(&text, received_ms)? {
                    Frame::Subscribed => {
                        eprintln!("paper reference connected: Binance one-second kline WebSocket")
                    }
                    Frame::OpenCandle => (),
                    Frame::Closed(symbol, point) => {
                        let mut series = feed
                            .series
                            .lock()
                            .map_err(|_| Error::Transport("Binance WS history lock"))?;
                        series
                            .iter_mut()
                            .find(|row| row.history.symbol == symbol)
                            .ok_or(Error::Field("Binance WS subscription symbol"))?
                            .append(point)?;
                        drop(series);
                        if let Some(wake) = &feed.wake {
                            wake.unpark();
                        }
                        last_close = Instant::now();
                    }
                }
            }
        }
        require(
            last_close.elapsed() < Duration::from_secs(15),
            "Binance WS close timeout",
        )?;
    }
    Ok(())
}

pub struct BinanceKlineStream {
    feed: Arc<Feed>,
    worker: Option<JoinHandle<()>>,
}

impl BinanceKlineStream {
    pub fn start(include_eth: bool) -> Result<Self> {
        Self::open(include_eth, None, None)
    }

    pub fn start_notifying(wake: thread::Thread) -> Result<Self> {
        Self::open(false, Some(wake), None)
    }

    pub fn start_notifying_with_proxy(wake: thread::Thread, proxy: &str) -> Result<Self> {
        Self::open(
            false,
            Some(wake),
            Some(crate::stream_proxy::Proxy::parse(proxy)?),
        )
    }

    fn open(
        include_eth: bool,
        wake: Option<thread::Thread>,
        proxy: Option<crate::stream_proxy::Proxy>,
    ) -> Result<Self> {
        let address = spot_stream::Address::new(ENDPOINT, ENDPOINT)?;
        let runtime = spot_stream::runtime()?;
        let mut series = vec![Series::new(BinanceSymbol::BtcUsdt)];
        if include_eth {
            series.push(Series::new(BinanceSymbol::EthUsdt));
        }
        let feed = Arc::new(Feed {
            series: Mutex::new(series),
            stop: AtomicBool::new(false),
            wake,
        });
        let worker_feed = feed.clone();
        let worker = thread::Builder::new()
            .name("paper-binance-ws".into())
            .spawn(move || {
                if worker_feed.wake.is_some() {
                    // Seed closed-candle history once. The session only publishes
                    // after a valid WebSocket close in the active connection.
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .and_then(|t| u64::try_from(t.as_millis()).ok());
                    if let Some(now) = now {
                        let mut history = BinanceHistory::new(BinanceSymbol::BtcUsdt);
                        if history.refresh(now).is_ok() {
                            if let Ok(mut series) = worker_feed.series.lock() {
                                if let Some(series) = series.first_mut() {
                                    series.history = history;
                                }
                            }
                        }
                    }
                }
                let mut reconnect_ms = 250;
                while !worker_feed.stop.load(Ordering::Relaxed) {
                    let start = Instant::now();
                    let result = runtime.block_on(session(
                        &address,
                        &worker_feed,
                        include_eth,
                        proxy.as_ref(),
                    ));
                    let Ok(mut state) = worker_feed.series.lock() else {
                        break;
                    };
                    for row in state.iter_mut() {
                        row.received_this_session = false;
                    }
                    drop(state);
                    if let Some(wake) = &worker_feed.wake {
                        wake.unpark();
                    }
                    if worker_feed.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Err(error) = result {
                        eprintln!("paper reference WebSocket reconnect: {error}");
                    }
                    if start.elapsed() >= Duration::from_secs(30) {
                        reconnect_ms = 250;
                    }
                    thread::park_timeout(Duration::from_millis(reconnect_ms));
                    reconnect_ms = reconnect_ms.saturating_mul(2).min(8_000);
                }
                runtime.shutdown_background();
            })
            .map_err(|_| Error::Transport("Binance WS worker start"))?;
        Ok(Self {
            feed,
            worker: Some(worker),
        })
    }

    pub fn with_fresh_history<T>(
        &self,
        symbol: BinanceSymbol,
        now_ms: u64,
        read: impl FnOnce(&BinanceHistory) -> T,
    ) -> Option<T> {
        let state = self.feed.series.lock().ok()?;
        let row = state
            .iter()
            .find(|row| row.history.symbol == symbol && row.fresh(now_ms))?;
        Some(read(&row.history))
    }
}

impl Drop for BinanceKlineStream {
    fn drop(&mut self) {
        self.feed.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn websocket_ingests_only_actual_closed_one_second_candles() {
        let frame = |interval, final_candle| {
            json!({"e":"kline","E":3000,"s":"ETHUSDT","k":{
                "s":"ETHUSDT","i":interval,"t":2000,"T":2999,"c":"3155.20000000","x":final_candle
            }})
            .to_string()
        };
        assert!(matches!(
            decode(&frame("1s", false), 3000),
            Ok(Frame::OpenCandle)
        ));
        assert!(decode(&frame("1s", true), 2998).is_err());
        assert!(matches!(
            decode(&frame("1s", true), 3001),
            Ok(Frame::Closed(
                BinanceSymbol::EthUsdt,
                BinancePoint {
                    at_ms: 2999,
                    price_micros: 3_155_200_000
                }
            ))
        ));
        assert!(decode(&frame("1m", true), 3001).is_err());
    }

    #[test]
    fn continuity_and_new_session_receipts_gate_the_reference() {
        let mut series = Series::new(BinanceSymbol::BtcUsdt);
        let candle = |second: u64| BinancePoint {
            at_ms: second.saturating_mul(1000).saturating_add(999),
            price_micros: 100_000_000,
        };
        for second in 1..60 {
            series.append(candle(second)).unwrap();
        }
        assert!(!series.fresh(60_000));
        series.append(candle(60)).unwrap();
        assert!(series.fresh(61_000));
        assert!(!series.fresh(63_500));
        series.received_this_session = false;
        series.append(candle(60)).unwrap();
        assert!(!series.fresh(61_000));
        series.append(candle(61)).unwrap();
        assert!(series.fresh(62_000));
        for second in 63..122 {
            series.append(candle(second)).unwrap();
        }
        assert!(!series.fresh(122_000));
        series.append(candle(122)).unwrap();
        assert!(series.fresh(123_000));
    }
}
