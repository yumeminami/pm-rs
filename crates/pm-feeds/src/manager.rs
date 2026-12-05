//! Read the existing Manager socket so Python and Rust can use the same books.
use crate::{require, Error, Result};
use pm_types::{BookLevel, DepthBook, InstrumentId, Micros, Price, Qty, BOOK_SIDE_LIMIT};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Number, Value};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_REPLY: u64 = 1_048_576;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug)]
pub enum ManagerSeries {
    Btc5,
    Eth5,
}

impl ManagerSeries {
    pub fn name(self) -> &'static str {
        match self {
            Self::Btc5 => "BTC5",
            Self::Eth5 => "ETH5",
        }
    }
    fn asset(self) -> &'static str {
        match self {
            Self::Btc5 => "btc",
            Self::Eth5 => "eth",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ManagerMarket {
    pub slug: String,
    pub condition_id: String,
    pub up_token: String,
    pub down_token: String,
    pub tick_pips: u32,
    pub minimum_size_micros: i64,
    pub fee_rate_ppm: Option<u32>,
    pub supports_twap60: bool,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManagerBook {
    pub bid_pips: Option<u32>,
    pub ask_pips: Option<u32>,
    pub bid_size_micros: Option<i64>,
    pub ask_size_micros: Option<i64>,
    pub bbo_at_ms: u64,
    pub depth_at_ms: Option<u64>,
}

pub struct ManagerDepth {
    pub sequence: u64,
    pub received_at_ms: u64,
    pub book: DepthBook,
}

impl ManagerBook {
    pub fn fresh(&self, now_ms: u64) -> bool {
        self.bid_pips
            .zip(self.ask_pips)
            .is_some_and(|(bid, ask)| bid < ask)
            && self.bbo_at_ms <= now_ms
            && now_ms.saturating_sub(self.bbo_at_ms) <= 2_000
    }
}

#[derive(Deserialize)]
struct RawMarket {
    slug: String,
    condition_id: String,
    tokens: Tokens,
    tick: Number,
    min_order_size: Number,
    fee_schedule: Option<FeeSchedule>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    resolution_source: String,
}

#[derive(Deserialize)]
struct Tokens {
    #[serde(rename = "Up")]
    up: String,
    #[serde(rename = "Down")]
    down: String,
}

#[derive(Deserialize)]
struct FeeSchedule {
    exponent: u32,
    rate: Number,
    #[serde(rename = "takerOnly")]
    taker_only: bool,
}

#[derive(Deserialize)]
struct RawBook {
    bid: Option<Number>,
    ask: Option<Number>,
    bid_size: Option<Number>,
    ask_size: Option<Number>,
    ts: Number,
    depth_ts: Option<Number>,
}

#[derive(Deserialize)]
struct RawDepth {
    token: String,
    sequence: u64,
    received_at: Number,
    bids: Vec<(Number, Number)>,
    asks: Vec<(Number, Number)>,
}

fn decimal(value: &Number, places: u32) -> Result<u64> {
    let factor = 10u64
        .checked_pow(places)
        .ok_or(Error::Field("Manager precision"))?;
    let text = value.to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let width = usize::try_from(places).map_err(|_| Error::Field("Manager precision"))?;
    let digits = fraction
        .get(..width.min(fraction.len()))
        .ok_or(Error::Field("Manager fraction"))?;
    let digits = format!("{digits:0<width$}");
    let whole = whole
        .parse::<u64>()
        .map_err(|_| Error::Field("Manager number"))?;
    let tail = digits
        .parse::<u64>()
        .map_err(|_| Error::Field("Manager fraction"))?;
    whole
        .checked_mul(factor)
        .and_then(|part| part.checked_add(tail))
        .ok_or(Error::Field("Manager number overflow"))
}

fn price(value: &Number) -> Result<u32> {
    Price::from_decimal_str(&value.to_string())
        .map(Price::pips)
        .map_err(|_| Error::Field("Manager price"))
}

fn positive_qty(value: &Number) -> Result<i64> {
    Qty::from_decimal_str(&value.to_string())
        .map(Qty::micros)
        .map_err(|_| Error::Field("Manager quantity"))
}

fn token(value: &str) -> Result<InstrumentId> {
    InstrumentId::from_decimal_str(value).map_err(|_| Error::Field("Manager token"))
}

pub struct ManagerFeed {
    path: PathBuf,
    stream: Option<BufReader<UnixStream>>,
}

impl ManagerFeed {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            stream: None,
        }
    }

    fn request<T: DeserializeOwned>(&mut self, request: Value) -> Result<T> {
        #[derive(Deserialize)]
        struct Reply {
            result: Option<Value>,
            error: Option<Value>,
        }
        let mut stream = match self.stream.take() {
            Some(stream) => stream,
            None => {
                let stream = UnixStream::connect(&self.path)
                    .map_err(|_| Error::Transport("Manager socket connect"))?;
                stream
                    .set_read_timeout(Some(IO_TIMEOUT))
                    .map_err(|_| Error::Transport("Manager read timeout"))?;
                stream
                    .set_write_timeout(Some(IO_TIMEOUT))
                    .map_err(|_| Error::Transport("Manager write timeout"))?;
                BufReader::new(stream)
            }
        };
        let line = format!("{request}\n");
        stream
            .get_mut()
            .write_all(line.as_bytes())
            .map_err(|_| Error::Transport("Manager socket write"))?;
        let mut bytes = Vec::new();
        stream
            .by_ref()
            .take(MAX_REPLY)
            .read_until(b'\n', &mut bytes)
            .map_err(|_| Error::Transport("Manager socket reply"))?;
        require(
            bytes.last() == Some(&b'\n'),
            "Manager reply framing or bound",
        )?;
        let reply: Reply =
            serde_json::from_slice(&bytes).map_err(|_| Error::Field("Manager reply schema"))?;
        require(reply.error.is_none(), "Manager rejected read")?;
        let result = serde_json::from_value(reply.result.unwrap_or(Value::Null))
            .map_err(|_| Error::Field("Manager result schema"))?;
        self.stream = Some(stream);
        Ok(result)
    }

    pub fn wait_for_update(&mut self, revision: Option<u64>, wait_ms: u32) -> Result<u64> {
        require(wait_ms <= 1000, "Manager wait bound")?;
        let revision = revision.map(i128::from).unwrap_or(-1);
        self.request(json!({"method":"wait_for_update","revision":revision,"timeout":f64::from(wait_ms)/1000.0}))
    }

    pub fn market(&mut self, series: ManagerSeries, window: u64) -> Result<Option<ManagerMarket>> {
        require(
            window > 0 && window.is_multiple_of(300),
            "Manager window boundary",
        )?;
        let mut cache: BTreeMap<String, Value> = self.request(json!({"method":"cache"}))?;
        let Some(market) = cache.remove(&format!("{}/{window}", series.name())) else {
            return Ok(None);
        };
        let market: RawMarket =
            serde_json::from_value(market).map_err(|_| Error::Field("Manager market schema"))?;
        let valid_condition = market
            .condition_id
            .strip_prefix("0x")
            .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
        require(
            market.slug == format!("{}-updown-5m-{window}", series.asset())
                && valid_condition
                && token(&market.tokens.up)? != token(&market.tokens.down)?,
            "Manager market identity",
        )?;
        let fee_rate_ppm = market
            .fee_schedule
            .filter(|s| s.exponent == 1 && s.taker_only)
            .map(|s| {
                decimal(&s.rate, 6).and_then(|rate| {
                    require(rate <= 1_000_000, "Manager fee rate")?;
                    u32::try_from(rate).map_err(|_| Error::Field("Manager fee rate"))
                })
            })
            .transpose()?;
        Ok(Some(ManagerMarket {
            slug: market.slug,
            condition_id: market.condition_id,
            up_token: market.tokens.up,
            down_token: market.tokens.down,
            tick_pips: price(&market.tick)?,
            minimum_size_micros: positive_qty(&market.min_order_size)?,
            fee_rate_ppm,
            supports_twap60: {
                let text = format!("{} {}", market.description, market.resolution_source)
                    .to_ascii_lowercase();
                text.contains("chainlink") && text.contains("twap-60s")
            },
        }))
    }

    pub fn book(&mut self, asset: &str) -> Result<Option<ManagerBook>> {
        token(asset)?;
        let reply: Option<RawBook> = self.request(json!({"method":"book","token":asset}))?;
        let size = |value: &Number| {
            Micros::from_decimal_str(&value.to_string())
                .map(Micros::micros)
                .map_err(|_| Error::Field("Manager book quantity"))
        };
        reply
            .map(|raw| {
                Ok(ManagerBook {
                    bid_pips: raw.bid.as_ref().map(price).transpose()?,
                    ask_pips: raw.ask.as_ref().map(price).transpose()?,
                    bid_size_micros: raw.bid_size.as_ref().map(size).transpose()?,
                    ask_size_micros: raw.ask_size.as_ref().map(size).transpose()?,
                    bbo_at_ms: decimal(&raw.ts, 3)?,
                    depth_at_ms: raw
                        .depth_ts
                        .as_ref()
                        .map(|at| decimal(at, 3))
                        .transpose()?
                        .filter(|at| *at != 0),
                })
            })
            .transpose()
    }

    pub fn depth(&mut self, asset: &str, now_ms: u64) -> Result<Option<ManagerDepth>> {
        let seconds = now_ms.checked_div(1000).unwrap_or_default();
        let milliseconds = now_ms.checked_rem(1000).unwrap_or_default();
        let now: Number = format!("{seconds}.{milliseconds:03}")
            .parse()
            .map_err(|_| Error::Field("Manager depth clock"))?;
        self.read_depth(asset, Some((now, now_ms)))
    }

    /// Evaluate snapshot age at the Manager under its book lock. The caller
    /// checks age and inter-market skew again after collecting its snapshots.
    pub fn latest_depth(&mut self, asset: &str) -> Result<Option<ManagerDepth>> {
        self.read_depth(asset, None)
    }

    fn read_depth(
        &mut self,
        asset: &str,
        clock: Option<(Number, u64)>,
    ) -> Result<Option<ManagerDepth>> {
        let id = token(asset)?;
        let response: Option<RawDepth> = self.request(json!({
            "method":"depth","token":asset,"now":clock.as_ref().map(|(stamp, _)| stamp),"max_age":2
        }))?;
        let Some(raw) = response else {
            return Ok(None);
        };
        require(token(&raw.token)? == id, "Manager depth token mismatch")?;
        let received_at_ms = decimal(&raw.received_at, 3)?;
        if clock.is_some_and(|(_, now_ms)| {
            received_at_ms > now_ms || now_ms.saturating_sub(received_at_ms) > 2_000
        }) {
            return Ok(None);
        }
        let levels = |levels: Vec<(Number, Number)>| -> Result<Vec<BookLevel>> {
            require(levels.len() <= BOOK_SIDE_LIMIT, "Manager depth level count")?;
            levels
                .into_iter()
                .map(|(p, q)| {
                    let price = Price::new(price(&p)?);
                    let size = Qty::new(positive_qty(&q)?)
                        .map_err(|_| Error::Field("Manager depth size"))?;
                    Ok((price, size))
                })
                .collect()
        };
        let mut book = DepthBook::default();
        book.snapshot(received_at_ms, &levels(raw.bids)?, &levels(raw.asks)?)
            .map_err(|_| Error::Field("Manager depth snapshot"))?;
        Ok(Some(ManagerDepth {
            sequence: raw.sequence,
            received_at_ms,
            book,
        }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn same_socket_reads_revision_market_and_source_timestamp() {
        let (client, peer) = UnixStream::pair().unwrap();
        let condition = format!("0x{}", "aa".repeat(32));
        let serve = std::thread::spawn(move || {
            let mut peer = BufReader::new(peer);
            let cases = [
                ("wait_for_update", json!(19)),
                (
                    "cache",
                    json!({"BTC5/1800000000": {"slug":"btc-updown-5m-1800000000",
                    "condition_id":condition,"tokens":{"Up":"12345","Down":"67890"},
                    "tick":0.01,"min_order_size":5.0,"fee_schedule":{"exponent":1,"rate":0.05,"takerOnly":true}},
                    "ETH15/1800000000":null}),
                ),
                (
                    "book",
                    json!({"bid":0.44,"ask":0.45,"bid_size":0,"ask_size":153.25,
                    "ts":1800000001.0158,"depth_ts":1800000000.9804}),
                ),
            ];
            for (method, result) in cases {
                let mut input = String::new();
                peer.read_line(&mut input).unwrap();
                let request: Value = serde_json::from_str(&input).unwrap();
                assert_eq!(request.get("method"), Some(&json!(method)));
                writeln!(peer.get_mut(), "{}", json!({"result": result})).unwrap();
            }
        });
        let mut adapter = ManagerFeed {
            path: PathBuf::new(),
            stream: Some(BufReader::new(client)),
        };
        assert_eq!(adapter.wait_for_update(None, 1000).unwrap(), 19);
        let market = adapter
            .market(ManagerSeries::Btc5, 1_800_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(market.minimum_size_micros, 5_000_000);
        assert_eq!(market.fee_rate_ppm, Some(50_000));
        let book = adapter.book(&market.up_token).unwrap().unwrap();
        assert_eq!(book.ask_pips, Some(4500));
        assert_eq!(book.ask_size_micros, Some(153_250_000));
        assert_eq!(book.depth_at_ms, Some(1_800_000_000_980));
        assert!(!book.fresh(1_800_000_001_014));
        assert!(book.fresh(1_800_000_003_015));
        assert!(!book.fresh(1_800_000_003_016));
        serve.join().unwrap();
    }

    #[test]
    fn ignores_a_partial_reply_and_discards_the_connection() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        let serve = std::thread::spawn(move || {
            let mut input = String::new();
            BufReader::new(&peer).read_line(&mut input).unwrap();
            peer.write_all(br#"{"result":19}"#).unwrap();
        });
        let mut adapter = ManagerFeed {
            path: PathBuf::new(),
            stream: Some(BufReader::new(client)),
        };
        assert!(adapter.wait_for_update(None, 0).is_err());
        assert!(adapter.stream.is_none());
        serve.join().unwrap();
    }
}
