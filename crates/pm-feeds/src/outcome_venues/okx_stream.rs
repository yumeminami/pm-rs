//! OKX outcome snapshots and unaggregated prints on fixed public streams.
use super::{
    okx_snapshot, okx_trade, parse_okx_proxy, Market, OkxBook, OkxTrade, Snapshot, Trade, Venue,
};
use crate::{require, stream_proxy::Proxy, ws, Error, Result};
use futures_util::{
    future::{select, try_join, Either},
    SinkExt, StreamExt,
};
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use std::{
    ffi::OsStr,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::{Error as WireError, Message};

const HOST: &str = "ws.okx.com";
const BOOKS: &str = "books5";
const TRADES: &str = "trades-all";
const MESSAGE_LIMIT: usize = 131_072;
const HEARTBEAT_IDLE: Duration = Duration::from_secs(15);
const HEARTBEAT_DEAD: Duration = Duration::from_secs(25);

#[derive(Deserialize)]
struct Argument<'a> {
    channel: &'a str,
    #[serde(rename = "instId")]
    market: &'a str,
}

#[derive(Deserialize)]
struct Frame<'a> {
    event: Option<&'a str>,
    arg: Option<Argument<'a>>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct BookFrame {
    #[serde(rename = "instId")]
    market: String,
    #[serde(flatten)]
    book: OkxBook,
}

pub enum OkxEvent {
    Book(Box<Snapshot>),
    Trades(Vec<Trade>),
}

struct Lane {
    channel: &'static str,
    socket: ws::Connection,
    received: Instant,
    ping_pending: bool,
    subscribed: bool,
}

impl Lane {
    async fn open(
        path: &str,
        channel: &'static str,
        market: &str,
        proxy: Option<&Proxy>,
    ) -> Result<Self> {
        let mut socket = ws::dial(
            &format!("wss://{HOST}/ws/v5/{path}"),
            HOST,
            443,
            true,
            proxy,
            MESSAGE_LIMIT,
        )
        .await
        .map_err(|error| Error::Transport(error.code))?;
        socket
            .send(Message::Text(
                json!({"op":"subscribe","args":[{"channel":channel,"instId":market}]})
                    .to_string()
                    .into(),
            ))
            .await
            .map_err(|_| Error::Transport("OKX subscription send"))?;
        Ok(Self {
            channel,
            socket,
            received: Instant::now(),
            ping_pending: false,
            subscribed: false,
        })
    }

    async fn heartbeat(&mut self) -> Result<()> {
        let age = self.received.elapsed();
        require(age < HEARTBEAT_DEAD, "OKX stream heartbeat deadline")?;
        if age >= HEARTBEAT_IDLE && !self.ping_pending {
            self.socket
                .send(Message::text("ping"))
                .await
                .map_err(|_| Error::Transport("OKX stream heartbeat send"))?;
            self.ping_pending = true;
        }
        Ok(())
    }

    async fn process(
        &mut self,
        raw: Option<core::result::Result<Message, WireError>>,
        market: &Market,
    ) -> Result<Option<OkxEvent>> {
        let message = raw
            .ok_or(Error::Transport("OKX stream closed"))?
            .map_err(|_| Error::Transport("OKX stream read"))?;
        self.received = Instant::now();
        self.ping_pending = false;
        let text = match message {
            Message::Text(text) => text,
            Message::Ping(_) => {
                self.socket
                    .flush()
                    .await
                    .map_err(|_| Error::Transport("OKX stream pong"))?;
                return Ok(None);
            }
            Message::Pong(_) => return Ok(None),
            _ => return Err(Error::Transport("OKX stream frame kind")),
        };
        if text == "pong" {
            return Ok(None);
        }
        decode(self.channel, market, &text, &mut self.subscribed)
    }
}

fn decode(
    channel: &str,
    market: &Market,
    text: &str,
    subscribed: &mut bool,
) -> Result<Option<OkxEvent>> {
    let frame: Frame<'_> =
        serde_json::from_str(text).map_err(|_| Error::Field("OKX stream JSON"))?;
    require(
        frame
            .arg
            .is_some_and(|arg| arg.channel == channel && arg.market == market.id),
        "OKX stream market binding",
    )?;
    if frame.event == Some("subscribe") {
        *subscribed = true;
        return Ok(None);
    }
    require(
        frame.event.is_none() && *subscribed,
        "OKX stream subscription state",
    )?;
    let data = frame
        .data
        .ok_or(Error::Field("OKX stream missing data"))?
        .get();
    if channel == BOOKS {
        let mut rows = serde_json::from_str::<Vec<BookFrame>>(data)
            .map_err(|_| Error::Field("OKX stream book"))?;
        require(rows.len() == 1, "OKX stream book count")?;
        let row = rows.pop().ok_or(Error::Field("OKX stream book empty"))?;
        require(
            row.market == market.id && row.book.bids.len() <= 5 && row.book.asks.len() <= 5,
            "OKX stream book scope",
        )?;
        return okx_snapshot(market.clone(), row.book, Instant::now())
            .map(Box::new)
            .map(OkxEvent::Book)
            .map(Some);
    }
    let rows = serde_json::from_str::<Vec<OkxTrade>>(data)
        .map_err(|_| Error::Field("OKX stream trade"))?;
    require(rows.len() <= 100, "OKX stream trade count")?;
    let mut trades = rows
        .into_iter()
        .map(|row| okx_trade(market, row))
        .collect::<Result<Vec<_>>>()?;
    trades.sort_by_key(|trade| (trade.at_ms, trade.id));
    Ok(Some(OkxEvent::Trades(trades)))
}

pub struct OkxPaperStream {
    runtime: tokio::runtime::Runtime,
    market: Market,
    book: Lane,
    trades: Lane,
}

impl OkxPaperStream {
    pub fn connect(market: Market, proxy: Option<&OsStr>) -> Result<Self> {
        require(
            market.venue == Venue::Okx && market.id.starts_with("BTC-UPDOWN-5MIN-"),
            "OKX stream market scope",
        )?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Transport("OKX stream runtime"))?;
        let proxy = parse_okx_proxy(proxy)?;
        let (book, trades) = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                try_join(
                    Lane::open("public", BOOKS, &market.id, proxy.as_ref()),
                    Lane::open("business", TRADES, &market.id, proxy.as_ref()),
                ),
            )
            .await
            .map_err(|_| Error::Transport("OKX stream connect deadline"))?
        })?;
        Ok(Self {
            runtime,
            market,
            book,
            trades,
        })
    }

    pub fn market(&self) -> &Market {
        &self.market
    }

    pub fn next_event(&mut self, wait: Duration) -> Result<Option<OkxEvent>> {
        let (book, trades, market) = (&mut self.book, &mut self.trades, &self.market);
        self.runtime.block_on(async {
            let result = tokio::time::timeout(wait, async {
                book.heartbeat().await?;
                trades.heartbeat().await?;
                let event = match select(trades.socket.next(), book.socket.next()).await {
                    Either::Left((raw, _)) => trades.process(raw, market).await?,
                    Either::Right((raw, _)) => book.process(raw, market).await?,
                };
                Ok(event.filter(|_| book.subscribed && trades.subscribed))
            })
            .await;
            result.unwrap_or(Ok(None))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn requires_ack_and_instrument_for_unaggregated_trade() {
        let market = Market {
            venue: Venue::Okx,
            id: "BTC-UPDOWN-5MIN-example".into(),
            label: "BTC",
            market_type: "rolling_up_down",
            settlement_reference: "index",
            starts_at_ms: Some(0),
            expires_at_ms: 300_000,
            threshold: None,
            collateral: "USDT".into(),
        };
        let trade = r#"{"arg":{"channel":"trades-all","instId":"BTC-UPDOWN-5MIN-example"},"data":[{"instId":"BTC-UPDOWN-5MIN-example","tradeId":"54","px":"0.84","sz":"30","side":"buy","ts":"1796396571458"}]}"#;
        let mut subscribed = false;
        assert!(decode(TRADES, &market, trade, &mut subscribed).is_err());
        let ack = r#"{"event":"subscribe","arg":{"channel":"trades-all","instId":"BTC-UPDOWN-5MIN-example"}}"#;
        assert!(decode(TRADES, &market, ack, &mut subscribed)
            .unwrap()
            .is_none());
        assert!(decode(BOOKS, &market, trade, &mut subscribed).is_err());
        let event = decode(TRADES, &market, trade, &mut subscribed).unwrap();
        assert!(
            matches!(event, Some(OkxEvent::Trades(rows)) if matches!(rows.as_slice(), [trade] if trade.id == 54 && trade.level.price_micros == 840_000))
        );
    }
}
