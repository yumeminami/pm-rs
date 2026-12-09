//! Subscribe to unauthenticated BTC and ETH trades with bounded delivery and reconnects.
use crate::{require, ws, Error, Result, FRAME_LIMIT};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_tungstenite::tungstenite::Message;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Venue {
    Coinbase,
    Hyperliquid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asset {
    Btc,
    Eth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpotTrade {
    pub venue: Venue,
    pub asset: Asset,
    pub exchange_ms: u64,
    pub received_ms: u64,
    pub price_micros: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Connected,
    Gap,
    Trade(SpotTrade),
}

impl Venue {
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Coinbase => "wss://ws-feed.exchange.coinbase.com",
            Self::Hyperliquid => "wss://api.hyperliquid.xyz/ws",
        }
    }

    pub(crate) fn subscriptions(self) -> Vec<Value> {
        match self {
            Self::Coinbase => vec![json!({"type":"subscribe","product_ids":["BTC-USD","ETH-USD"],"channels":["matches"]})],
            Self::Hyperliquid => ["BTC", "ETH"].map(|coin| json!({"method":"subscribe","subscription":{"type":"trades","coin":coin}})).into(),
        }
    }
}

pub(crate) struct Address {
    url: String,
    host: String,
    port: u16,
    tls: bool,
}

impl Address {
    pub(crate) fn new(url: &str, public: &str) -> Result<Self> {
        let uri: hyper::Uri = url.parse().map_err(|_| Error::Field("public stream URL"))?;
        let host = uri
            .host()
            .ok_or(Error::Field("public stream host"))?
            .trim_matches(['[', ']']);
        let authority = uri
            .authority()
            .ok_or(Error::Field("public stream authority"))?;
        require(
            url.len() <= 512
                && !url.contains('#')
                && !authority.as_str().contains('@')
                && uri.path_and_query().is_none_or(|p| p.query().is_none()),
            "public stream URL",
        )?;
        let tls = url == public;
        require(
            tls || (uri.scheme_str() == Some("ws")
                && host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())),
            "public stream allowlist",
        )?;
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        require(
            port > 0 && (uri.port_u16().is_some() || authority.as_str() == authority.host()),
            "public stream port",
        )?;
        Ok(Self {
            url: url.into(),
            host: host.into(),
            port,
            tls,
        })
    }

    pub(crate) async fn subscribe(&self, requests: Vec<Value>) -> Result<ws::Connection> {
        self.subscribe_with_proxy(requests, None).await
    }

    pub(crate) async fn subscribe_with_proxy(
        &self,
        requests: Vec<Value>,
        proxy: Option<&crate::stream_proxy::Proxy>,
    ) -> Result<ws::Connection> {
        let mut socket = ws::dial(
            &self.url,
            &self.host,
            self.port,
            self.tls,
            proxy,
            FRAME_LIMIT,
        )
        .await
        .map_err(|error| Error::Transport(error.code))?;
        for request in requests {
            socket
                .send(Message::text(request.to_string()))
                .await
                .map_err(|_| Error::Transport("public stream subscription"))?;
        }
        Ok(socket)
    }
}

pub(crate) async fn text(socket: &mut ws::Connection) -> Result<Option<String>> {
    match socket.next().await {
        Some(Ok(Message::Text(value))) => Ok(Some(value.to_string())),
        Some(Ok(Message::Ping(_))) => {
            socket
                .flush()
                .await
                .map_err(|_| Error::Transport("public stream pong"))?;
            Ok(None)
        }
        Some(Ok(Message::Pong(_))) => Ok(None),
        _ => Err(Error::Transport("public stream read")),
    }
}

fn decode(venue: Venue, text: &str, received_ms: u64) -> Result<Vec<SpotTrade>> {
    let frame: Value = serde_json::from_str(text).map_err(|_| Error::Field("spot JSON"))?;
    let string = |row: &Value, key| -> Result<String> {
        row.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(Error::Field("spot trade field"))
    };
    let trade = |symbol: &str, exchange_ms, price: &str| -> Result<SpotTrade> {
        let asset = match symbol {
            "BTC-USD" | "BTC" => Asset::Btc,
            "ETH-USD" | "ETH" => Asset::Eth,
            _ => return Err(Error::Field("spot trade symbol")),
        };
        require(exchange_ms > 0, "spot trade time")?;
        Ok(SpotTrade {
            venue,
            asset,
            exchange_ms,
            received_ms,
            price_micros: crate::reference_micros(price).map_err(|_| Error::Field("spot price"))?,
        })
    };
    match venue {
        Venue::Coinbase => match frame.get("type").and_then(Value::as_str) {
            Some("match" | "last_match") => {
                let exchange = crate::parse::date(&string(&frame, "time")?)? / 1_000_000;
                Ok(vec![trade(
                    &string(&frame, "product_id")?,
                    exchange,
                    &string(&frame, "price")?,
                )?])
            }
            Some("subscriptions") => Ok(Vec::new()),
            _ => Err(Error::Field("Coinbase stream message")),
        },
        Venue::Hyperliquid => match frame.get("channel").and_then(Value::as_str) {
            Some("subscriptionResponse" | "pong") => Ok(Vec::new()),
            Some("trades") => {
                let rows = frame
                    .get("data")
                    .and_then(Value::as_array)
                    .ok_or(Error::Field("spot trade batch"))?;
                require(rows.len() <= 1024, "spot trade batch bound")?;
                rows.iter()
                    .map(|row| {
                        trade(
                            &string(row, "coin")?,
                            row.get("time")
                                .and_then(Value::as_u64)
                                .ok_or(Error::Field("spot trade timestamp"))?,
                            &string(row, "px")?,
                        )
                    })
                    .collect()
            }
            _ => Err(Error::Field("Hyperliquid stream message")),
        },
    }
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("public stream runtime"))
}

struct Output {
    events: SyncSender<Notice>,
    stop: AtomicBool,
    drops: AtomicU64,
}

impl Output {
    fn send(&self, event: Notice) -> Result<()> {
        match self.events.try_send(event) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.drops.fetch_add(1, Ordering::Relaxed);
                Err(Error::Transport("spot delivery overflow"))
            }
            Err(TrySendError::Disconnected(_)) => Err(Error::Transport("spot delivery closed")),
        }
    }
}

async fn session(address: &Address, venue: Venue, out: &Output) -> Result<()> {
    let mut socket = tokio::time::timeout(
        Duration::from_secs(4),
        address.subscribe(venue.subscriptions()),
    )
    .await
    .map_err(|_| Error::Transport("spot connect timeout"))??;
    out.send(Notice::Connected)?;
    let mut last = Instant::now();
    while !out.stop.load(Ordering::Relaxed) {
        if let Ok(frame) = tokio::time::timeout(Duration::from_millis(250), text(&mut socket)).await
        {
            if let Some(text) = frame? {
                let received_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|d| u64::try_from(d.as_millis()).ok())
                    .ok_or(Error::Field("spot receipt time"))?;
                for trade in decode(venue, &text, received_ms)? {
                    out.send(Notice::Trade(trade))?;
                }
            }
            last = Instant::now();
        }
        require(
            last.elapsed() < Duration::from_secs(15),
            "spot read timeout",
        )?;
    }
    Ok(())
}

pub struct SpotStream {
    events: Receiver<Notice>,
    output: Arc<Output>,
    worker: Option<JoinHandle<()>>,
}

impl SpotStream {
    pub fn start(venue: Venue, endpoint: &str) -> Result<Self> {
        let address = Address::new(endpoint, venue.endpoint())?;
        let runtime = runtime()?;
        let (sender, events) = mpsc::sync_channel(1024);
        let output = Arc::new(Output {
            events: sender,
            stop: AtomicBool::new(false),
            drops: AtomicU64::new(0),
        });
        let out = output.clone();
        let worker = thread::Builder::new()
            .spawn(move || {
                let mut backoff = 250_u64;
                while !out.stop.load(Ordering::Relaxed) {
                    let start = Instant::now();
                    if runtime.block_on(session(&address, venue, &out)).is_err() {
                        let _ = out.send(Notice::Gap);
                    }
                    if start.elapsed() >= Duration::from_secs(30) {
                        backoff = 250;
                    }
                    for _ in 0..backoff / 50 {
                        if out.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                    backoff = backoff.saturating_mul(2).min(8000);
                }
                runtime.shutdown_background();
            })
            .map_err(|_| Error::Transport("spot worker start"))?;
        Ok(Self {
            events,
            output,
            worker: Some(worker),
        })
    }

    pub fn take(&self) -> Option<Notice> {
        self.events.try_recv().ok()
    }

    pub fn dropped(&self) -> u64 {
        self.output.drops.load(Ordering::Relaxed)
    }
}

impl Drop for SpotStream {
    fn drop(&mut self) {
        self.output.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
