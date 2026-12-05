//! Public OKX and Hyperliquid outcome markets. No account or signing access.
use crate::{
    http::{fetch_path_proxy, public_info, Endpoint, Reply},
    require, Error, Result,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use std::{
    ffi::OsStr,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(feature = "market-stream")]
mod okx_stream;
#[cfg(feature = "market-stream")]
pub use okx_stream::{OkxEvent, OkxPaperStream};

const FIVE_MINUTES_MS: u64 = 300_000;
const BTC5_OKX: &str = "BTC-UPDOWN-5MIN";
const INFO_BOUND: usize = 1_048_576;
const SCALE: i64 = 1_000_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Venue {
    Okx,
    Hyperliquid,
}

#[derive(Clone, Debug, Serialize)]
pub struct Market {
    pub venue: Venue,
    pub id: String,
    pub label: &'static str,
    pub market_type: &'static str,
    pub settlement_reference: &'static str,
    pub starts_at_ms: Option<u64>,
    pub expires_at_ms: u64,
    pub threshold: Option<String>,
    pub collateral: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Level {
    pub price_micros: i64,
    pub size_micros: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Side {
    pub label: &'static str,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub market: Market,
    pub observed_at_ms: u64,
    pub book_at_ms: u64,
    pub book_request_ms: u64,
    pub up: Side,
    pub down: Side,
    // One shared book. Down is the complement of Up; order capacity isn't doubled.
    pub depth_model: &'static str,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OkxInstrument {
    inst_id: String,
    series_id: String,
    state: String,
    exp_time: String,
    settle_ccy: String,
    stk: String,
}

#[derive(Deserialize)]
struct OkxReply<T> {
    code: String,
    data: Vec<T>,
}

#[derive(Deserialize)]
struct OkxBook {
    ts: String,
    bids: Vec<Vec<String>>,
    asks: Vec<Vec<String>>,
}

#[derive(Deserialize)]
struct HyperMarkets {
    outcomes: Vec<HyperOutcome>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyperOutcome {
    outcome: u64,
    name: String,
    description: String,
    quote_token: Option<String>,
    side_specs: Vec<HyperSide>,
}

#[derive(Deserialize)]
struct HyperSide {
    name: String,
}

#[derive(Deserialize)]
struct HyperBook {
    coin: String,
    time: u64,
    levels: [Vec<HyperLevel>; 2],
}

#[derive(Deserialize)]
struct HyperLevel {
    px: String,
    sz: String,
}

pub fn now_ms() -> Result<u64> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Field("outcomes local time"))?;
    u64::try_from(time.as_millis()).map_err(|_| Error::Field("outcomes local time range"))
}

fn parse<T: DeserializeOwned>(reply: Reply) -> Result<T> {
    require(reply.status == 200, "outcomes HTTP response")?;
    serde_json::from_slice(&reply.body).map_err(|_| Error::Field("outcomes JSON response"))
}

fn parse_okx_proxy(proxy: Option<&OsStr>) -> Result<Option<crate::stream_proxy::Proxy>> {
    proxy
        .map(|raw| {
            let raw = raw
                .to_str()
                .ok_or(Error::Field("OKX public proxy encoding"))?;
            crate::stream_proxy::Proxy::parse(raw)
        })
        .transpose()
}

fn okx_read(endpoint: &Endpoint, path: &str, proxy: Option<&OsStr>) -> Result<Reply> {
    fetch_path_proxy(endpoint, path, parse_okx_proxy(proxy)?.as_ref())
}

fn read_okx<T: DeserializeOwned>(
    endpoint: &Endpoint,
    path: &str,
    proxy: Option<&OsStr>,
) -> Result<Vec<T>> {
    let response: OkxReply<T> = parse(okx_read(endpoint, path, proxy)?)?;
    require(response.code == "0", "OKX outcomes API status")?;
    Ok(response.data)
}

fn hyper_info<T: DeserializeOwned>(endpoint: &Endpoint, value: serde_json::Value) -> Result<T> {
    let body = serde_json::to_vec(&value).map_err(|_| Error::Field("Hyperliquid info query"))?;
    parse(public_info(endpoint, body, INFO_BOUND)?)
}

fn number(text: &str) -> Result<i64> {
    crate::reference_micros(text).map_err(|_| Error::Field("outcomes decimal"))
}

fn epoch(text: &str) -> Result<u64> {
    text.parse()
        .map_err(|_| Error::Field("outcomes exchange time"))
}

fn level(price: &str, size: &str) -> Result<Level> {
    let price_micros = number(price)?;
    let size_micros = number(size)?;
    require(
        (1..SCALE).contains(&price_micros) && size_micros > 0,
        "outcomes level range",
    )?;
    Ok(Level {
        price_micros,
        size_micros,
    })
}

fn snapshot(
    market: Market,
    book_at_ms: u64,
    elapsed: Instant,
    bids: Vec<Level>,
    asks: Vec<Level>,
    labels: [&'static str; 2],
) -> Result<Snapshot> {
    let observed_at_ms = now_ms()?;
    require(
        book_at_ms > 0 && book_at_ms <= observed_at_ms,
        "outcomes book clock",
    )?;
    require(
        bids.len() <= 50
            && asks.len() <= 50
            && bids.windows(2).all(|pair| {
                pair.first()
                    .zip(pair.last())
                    .is_some_and(|(a, b)| a.price_micros > b.price_micros)
            })
            && asks.windows(2).all(|pair| {
                pair.first()
                    .zip(pair.last())
                    .is_some_and(|(a, b)| a.price_micros < b.price_micros)
            })
            && bids
                .first()
                .zip(asks.first())
                .is_none_or(|(b, a)| b.price_micros < a.price_micros),
        "outcomes book order",
    )?;
    let complement = |rows: &[Level]| {
        rows.iter()
            .map(|r| Level {
                price_micros: SCALE.saturating_sub(r.price_micros),
                size_micros: r.size_micros,
            })
            .collect()
    };
    let down = Side {
        label: labels[1],
        bids: complement(&asks),
        asks: complement(&bids),
    };
    Ok(Snapshot {
        market,
        observed_at_ms,
        book_at_ms,
        book_request_ms: u64::try_from(elapsed.elapsed().as_millis()).unwrap_or(u64::MAX),
        up: Side {
            label: labels[0],
            bids,
            asks,
        },
        down,
        depth_model: "complementary_shared",
    })
}

fn okx_market(instruments: Vec<OkxInstrument>, now: u64) -> Result<Option<Market>> {
    let mut current = None;
    for row in instruments {
        if row.series_id != BTC5_OKX || row.state != "live" || row.settle_ccy != "USDT" {
            continue;
        }
        require(
            row.inst_id.len() <= 64
                && row.inst_id.starts_with("BTC-UPDOWN-5MIN-")
                && row
                    .inst_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "OKX event instrument",
        )?;
        let end = epoch(&row.exp_time)?;
        let start = end.saturating_sub(FIVE_MINUTES_MS);
        if !(start..end).contains(&now)
            || current
                .as_ref()
                .is_some_and(|m: &Market| m.expires_at_ms <= end)
        {
            continue;
        }
        current = Some(Market {
            venue: Venue::Okx,
            id: row.inst_id,
            label: "BTC 5m Up / Down",
            market_type: "rolling_up_down",
            settlement_reference: "OKX BTC-USDT index",
            starts_at_ms: Some(start),
            expires_at_ms: end,
            threshold: Some(row.stk).filter(|price| number(price).is_ok_and(|px| px > 0)),
            collateral: row.settle_ccy,
        });
    }
    Ok(current)
}

pub fn discover_okx(proxy: Option<&OsStr>) -> Result<Option<Market>> {
    let rows = read_okx(
        &Endpoint::okx()?,
        "/api/v5/public/instruments?instType=EVENTS&seriesId=BTC-UPDOWN-5MIN",
        proxy,
    )?;
    okx_market(rows, now_ms()?)
}

pub fn okx(proxy: Option<&OsStr>) -> Result<Option<Snapshot>> {
    let Some(market) = discover_okx(proxy)? else {
        return Ok(None);
    };
    let started = Instant::now();
    let book = read_okx::<OkxBook>(
        &Endpoint::okx()?,
        &format!("/api/v5/market/books?instId={}&sz=20", market.id),
        proxy,
    )?
    .into_iter()
    .next()
    .ok_or(Error::Field("OKX outcomes book empty"))?;
    okx_snapshot(market, book, started).map(Some)
}

fn okx_snapshot(market: Market, book: OkxBook, started: Instant) -> Result<Snapshot> {
    let levels = |rows: Vec<Vec<String>>| -> Result<Vec<_>> {
        rows.into_iter()
            .map(|raw| {
                let [price, size, ..] = raw.as_slice() else {
                    return Err(Error::Field("OKX outcome book level"));
                };
                level(price, size)
            })
            .collect()
    };
    snapshot(
        market,
        epoch(&book.ts)?,
        started,
        levels(book.bids)?,
        levels(book.asks)?,
        ["Up", "Down"],
    )
}

fn expiry(value: &str) -> Result<u64> {
    let (date, minute) = value
        .split_once('-')
        .ok_or(Error::Field("Hyperliquid outcome expiry"))?;
    require(
        date.len() == 8
            && minute.len() == 4
            && value.bytes().all(|b| b.is_ascii_digit() || b == b'-'),
        "Hyperliquid outcome expiry",
    )?;
    let value = format!(
        "{}-{}-{}T{}:{}:00Z",
        date.get(..4)
            .ok_or(Error::Field("Hyperliquid outcome expiry"))?,
        date.get(4..6)
            .ok_or(Error::Field("Hyperliquid outcome expiry"))?,
        date.get(6..)
            .ok_or(Error::Field("Hyperliquid outcome expiry"))?,
        minute
            .get(..2)
            .ok_or(Error::Field("Hyperliquid outcome expiry"))?,
        minute
            .get(2..)
            .ok_or(Error::Field("Hyperliquid outcome expiry"))?
    );
    let time = time::OffsetDateTime::parse(&value, &time::format_description::well_known::Rfc3339)
        .map_err(|_| Error::Field("Hyperliquid outcome expiry"))?;
    time.unix_timestamp()
        .checked_mul(1_000)
        .and_then(|ms| u64::try_from(ms).ok())
        .ok_or(Error::Field("Hyperliquid outcome time range"))
}

fn hyper_market(response: HyperMarkets, now: u64) -> Result<Option<Market>> {
    let mut next = None;
    for row in response.outcomes {
        if row.name != "template:binaryPrice"
            || !matches!(row.side_specs.as_slice(),
                [yes, no] if yes.name == "template:Yes" && no.name == "template:No")
        {
            continue;
        }
        let fields = row
            .description
            .split('|')
            .filter_map(|part| part.split_once(':'))
            .collect::<std::collections::BTreeMap<_, _>>();
        if fields.get("perp") != Some(&"BTC")
            || fields.get("priceDescription")
                != Some(&"the Hyperliquid BTC perp 5-minute candle close reference")
        {
            continue;
        }
        let expires = expiry(
            fields
                .get("time")
                .ok_or(Error::Field("Hyperliquid outcome expiry missing"))?,
        )?;
        if expires <= now
            || next
                .as_ref()
                .is_some_and(|m: &Market| m.expires_at_ms <= expires)
        {
            continue;
        }
        let threshold = fields
            .get("threshold")
            .ok_or(Error::Field("Hyperliquid outcome threshold"))?;
        require(number(threshold)? > 0, "Hyperliquid outcome threshold")?;
        let collateral = row
            .quote_token
            .ok_or(Error::Field("Hyperliquid outcome collateral"))?;
        require(
            !collateral.is_empty()
                && collateral.len() <= 16
                && collateral.bytes().all(|b| b.is_ascii_alphanumeric()),
            "Hyperliquid amount denomination",
        )?;
        next = Some(Market {
            venue: Venue::Hyperliquid,
            id: format!("#{}0", row.outcome),
            label: "BTC 5m close threshold",
            market_type: "close_threshold",
            settlement_reference: "Hyperliquid BTC perpetual 5m candle close",
            starts_at_ms: None,
            expires_at_ms: expires,
            threshold: Some((*threshold).into()),
            collateral,
        });
    }
    Ok(next)
}

pub fn hyperliquid() -> Result<Option<Snapshot>> {
    let endpoint = Endpoint::hyperliquid()?;
    let markets = hyper_info(&endpoint, json!({"type":"outcomeMeta"}))?;
    let Some(market) = hyper_market(markets, now_ms()?)? else {
        return Ok(None);
    };
    let started = Instant::now();
    let book: Option<HyperBook> = hyper_info(&endpoint, json!({"type":"l2Book","coin":market.id}))?;
    let Some(book) = book else {
        return Ok(None);
    };
    require(book.coin == market.id, "Hyperliquid outcome book identity")?;
    let [bids, asks] = book.levels;
    let levels = |rows: Vec<HyperLevel>| {
        rows.into_iter()
            .map(|row| level(&row.px, &row.sz))
            .collect::<Result<Vec<_>>>()
    };
    snapshot(
        market,
        book.time,
        started,
        levels(bids)?,
        levels(asks)?,
        ["Yes", "No"],
    )
    .map(Some)
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Aggressor {
    Buy,
    Sell,
}

#[derive(Clone, Debug, Serialize)]
pub struct Trade {
    pub id: u64,
    pub at_ms: u64,
    pub aggressor: Aggressor,
    pub level: Level,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OkxTrade {
    inst_id: String,
    trade_id: String,
    ts: String,
    side: String,
    px: String,
    sz: String,
}

#[derive(Deserialize)]
struct HyperTrade {
    coin: String,
    tid: u64,
    time: u64,
    side: String,
    px: String,
    sz: String,
}

fn okx_trade(market: &Market, row: OkxTrade) -> Result<Trade> {
    require(row.inst_id == market.id, "OKX trade instrument")?;
    let aggressor = match row.side.as_str() {
        "buy" => Aggressor::Buy,
        "sell" => Aggressor::Sell,
        _ => return Err(Error::Field("OKX trade aggressor")),
    };
    Ok(Trade {
        id: epoch(&row.trade_id)?,
        at_ms: epoch(&row.ts)?,
        aggressor,
        level: level(&row.px, &row.sz)?,
    })
}

pub fn recent_trades(market: &Market, okx_proxy: Option<&OsStr>) -> Result<Vec<Trade>> {
    let mut rows = match market.venue {
        Venue::Okx => read_okx::<OkxTrade>(
            &Endpoint::okx()?,
            &format!("/api/v5/market/trades?instId={}&limit=100", market.id),
            okx_proxy,
        )?
        .into_iter()
        .map(|row| okx_trade(market, row))
        .collect::<Result<Vec<_>>>()?,
        Venue::Hyperliquid => hyper_info::<Option<Vec<HyperTrade>>>(
            &Endpoint::hyperliquid()?,
            json!({"type":"recentTrades","coin":market.id}),
        )?
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            require(row.coin == market.id, "Hyperliquid trade instrument")?;
            let aggressor = match row.side.as_str() {
                "B" => Aggressor::Buy,
                "A" => Aggressor::Sell,
                _ => return Err(Error::Field("Hyperliquid trade aggressor")),
            };
            Ok(Trade {
                id: row.tid,
                at_ms: row.time,
                aggressor,
                level: level(&row.px, &row.sz)?,
            })
        })
        .collect::<Result<Vec<_>>>()?,
    };
    rows.sort_by_key(|row| (row.at_ms, row.id));
    Ok(rows)
}

#[derive(Debug, Serialize)]
pub struct Resolution {
    pub yes_micros: i64,
    pub observed_at_ms: u64,
    pub evidence_hash: [u8; 32],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OkxResolution {
    inst_id: String,
    exp_time: String,
    state: String,
    disputed: bool,
    outcome: String,
    settle_value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HyperResolution {
    spec: HyperOutcome,
    settle_fraction: String,
}

fn hyper_resolution(market: &Market, body: &[u8]) -> Result<Option<i64>> {
    let result: Option<HyperResolution> = serde_json::from_slice(body)
        .map_err(|_| Error::Field("Hyperliquid outcome settlement JSON"))?;
    let Some(row) = result else {
        return Ok(None);
    };
    let expected = market.expires_at_ms;
    let spec = hyper_market(
        HyperMarkets {
            outcomes: vec![row.spec],
        },
        expected.saturating_sub(1),
    )?
    .ok_or(Error::Field("Hyperliquid settlement market identity"))?;
    require(
        spec.id == market.id
            && spec.expires_at_ms == expected
            && spec.threshold == market.threshold
            && spec.collateral == market.collateral,
        "Hyperliquid settlement market identity",
    )?;
    let fraction = &row.settle_fraction;
    let yes = crate::reference::nonnegative_micros(fraction)
        .map_err(|_| Error::Field("Hyperliquid settlement decimal"))?;
    let exceeds_one = fraction.split_once('.').is_some_and(|(whole, decimals)| {
        whole.trim_start_matches('0') == "1" && decimals.bytes().any(|digit| digit != b'0')
    });
    require(
        (0..=SCALE).contains(&yes) && !exceeds_one,
        "Hyperliquid settlement range",
    )?;
    Ok(Some(yes))
}

pub fn resolution(market: &Market, okx_proxy: Option<&OsStr>) -> Result<Option<Resolution>> {
    let expected = market.expires_at_ms;
    if now_ms()? < expected {
        return Ok(None);
    }
    let (reply, yes_micros) = match market.venue {
        Venue::Okx => {
            let reply = okx_read(
                &Endpoint::okx()?,
                &format!(
                    "/api/v5/public/event-contract/markets?seriesId={BTC5_OKX}&instId={}",
                    market.id
                ),
                okx_proxy,
            )?;
            require(reply.status == 200, "OKX settlement HTTP status")?;
            let payload: OkxReply<OkxResolution> = serde_json::from_slice(&reply.body)
                .map_err(|_| Error::Field("OKX outcome settlement JSON"))?;
            require(
                payload.code == "0" && payload.data.len() <= 1,
                "OKX settlement scope",
            )?;
            let Some(row) = payload.data.into_iter().next() else {
                return Ok(None);
            };
            require(
                row.inst_id == market.id && epoch(&row.exp_time)? == expected,
                "OKX settlement market identity",
            )?;
            if row.state != "expired" || row.disputed || row.settle_value.is_empty() {
                return Ok(None);
            }
            let yes = match row.outcome.as_str() {
                "1" => SCALE,
                "2" => 0,
                _ => return Ok(None),
            };
            (reply, yes)
        }
        Venue::Hyperliquid => {
            let outcome = market
                .id
                .strip_prefix('#')
                .and_then(|id| id.strip_suffix('0'))
                .ok_or(Error::Field("Hyperliquid outcome ID"))?
                .parse::<u64>()
                .map_err(|_| Error::Field("Hyperliquid outcome ID"))?;
            let request = serde_json::to_vec(&json!({"type":"settledOutcome","outcome":outcome}))
                .map_err(|_| Error::Field("Hyperliquid settlement request"))?;
            let reply = public_info(&Endpoint::hyperliquid()?, request, INFO_BOUND)?;
            require(reply.status == 200, "Hyperliquid settlement HTTP status")?;
            let Some(yes) = hyper_resolution(market, &reply.body)? else {
                return Ok(None);
            };
            (reply, yes)
        }
    };
    Ok(Some(Resolution {
        yes_micros,
        observed_at_ms: now_ms()?,
        evidence_hash: pm_codec::sha256(&reply.body),
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_active_okx_btc_five_minute_instrument_is_selected() {
        let row = |id: &str, exp: &str| OkxInstrument {
            inst_id: id.into(),
            series_id: BTC5_OKX.into(),
            state: "live".into(),
            exp_time: exp.into(),
            settle_ccy: "USDT".into(),
            stk: "51042.8".into(),
        };
        let selected = okx_market(
            vec![
                row("BTC-UPDOWN-5MIN-next", "900000"),
                row("BTC-UPDOWN-5MIN-current", "600000"),
                row("BTC-UPDOWN-5MIN-ended", "300000"),
            ],
            350_000,
        )
        .unwrap()
        .unwrap();
        assert_eq!(selected.id, "BTC-UPDOWN-5MIN-current");
        assert_eq!(selected.starts_at_ms, Some(300_000));
    }

    #[test]
    fn hyperliquid_uses_binary_five_minute_candle_reference_and_exact_threshold() {
        let candidate = |outcome, description: &str| HyperOutcome {
            outcome,
            name: "template:binaryPrice".into(),
            description: description.into(),
            quote_token: Some("USDC".into()),
            side_specs: vec![
                HyperSide {
                    name: "template:Yes".into(),
                },
                HyperSide {
                    name: "template:No".into(),
                },
            ],
        };
        let valid = "perp:BTC|priceDescription:the Hyperliquid BTC perp 5-minute candle close reference|seconds:1|threshold:51042.8|time:20261204-0945";
        let market = hyper_market(
            HyperMarkets {
                outcomes: vec![
                    candidate(1, &valid.replace("5-minute", "15-minute")),
                    candidate(58279, valid),
                ],
            },
            expiry("20261204-0940").unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(market.id, "#582790");
        assert_eq!(market.threshold.as_deref(), Some("51042.8"));
        assert_eq!(market.starts_at_ms, None);
    }

    #[test]
    fn hyperliquid_public_settlement_supports_both_binary_results_and_fractional_payout() {
        let market = Market {
            venue: Venue::Hyperliquid,
            id: "#583060".into(),
            label: "BTC 5m close threshold",
            market_type: "close_threshold",
            settlement_reference: "Hyperliquid BTC perpetual 5m candle close",
            starts_at_ms: None,
            expires_at_ms: expiry("20261204-1010").unwrap(),
            threshold: Some("50550".into()),
            collateral: "USDC".into(),
        };
        let response = |fraction: &str| {
            serde_json::to_vec(&json!({
                "spec": {
                    "outcome": 58306,
                    "name": "template:binaryPrice",
                    "description": "perp:BTC|priceDescription:the Hyperliquid BTC perp 5-minute candle close reference|seconds:1|threshold:50550|time:20261204-1010",
                    "sideSpecs": [{"name": "template:Yes"}, {"name": "template:No"}],
                    "quoteToken": "USDC",
                    "venue": "fox"
                },
                "settleFraction": fraction,
                "details": "template"
            }))
            .unwrap()
        };
        for (fraction, expected) in [("0.0", 0), ("1.0", SCALE), ("0.3333335", 333_334)] {
            assert_eq!(
                hyper_resolution(&market, &response(fraction)).unwrap(),
                Some(expected)
            );
        }
        for fraction in ["-0.01", "1.01", "1.0000001", "0.", ""] {
            assert!(hyper_resolution(&market, &response(fraction)).is_err());
        }
        assert!(number("0.0").is_err());
    }

    #[test]
    fn up_and_down_share_the_same_depth_in_opposite_directions() {
        let market = Market {
            venue: Venue::Hyperliquid,
            id: "example".into(),
            label: "BTC",
            market_type: "test",
            settlement_reference: "test",
            starts_at_ms: None,
            expires_at_ms: u64::MAX,
            threshold: None,
            collateral: "USDC".into(),
        };
        let state = snapshot(
            market,
            1,
            Instant::now(),
            vec![level("0.45", "8.2").unwrap()],
            vec![level("0.52", "3.5").unwrap()],
            ["Yes", "No"],
        )
        .unwrap();
        assert_eq!(state.down.bids.first().unwrap().price_micros, 480_000);
        assert_eq!(state.down.asks.first().unwrap().price_micros, 550_000);
        assert_eq!(state.down.asks.first().unwrap().size_micros, 8_200_000);
    }
}
