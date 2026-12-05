//! Raw API schemas are validated here; exact numeric values enter the pure book.
use crate::{require, BookTracker, Error, MarketFact, Result};
use pm_types::{BookLevel, BookUpdate, InstrumentId, Micros, Price, Qty, Side, BOOK_SIDE_LIMIT};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct Header {
    event_type: String,
}
#[derive(Deserialize)]
pub(crate) struct Level {
    price: String,
    size: String,
}
#[derive(Deserialize)]
struct Snapshot {
    market: String,
    asset_id: String,
    timestamp: String,
    bids: Vec<Level>,
    asks: Vec<Level>,
    hash: Option<String>,
    tick_size: Option<Box<RawValue>>,
}
#[derive(Deserialize)]
struct Change {
    asset_id: String,
    price: String,
    size: String,
    side: String,
    hash: Option<String>,
    best_bid: Option<String>,
    best_ask: Option<String>,
}
#[derive(Deserialize)]
struct Changes {
    market: String,
    timestamp: String,
    price_changes: Vec<Change>,
}
#[derive(Deserialize)]
struct Tick {
    market: String,
    asset_id: String,
    timestamp: String,
    old_tick_size: Option<String>,
    new_tick_size: String,
}
#[derive(Deserialize)]
struct Trade {
    market: String,
    asset_id: String,
    timestamp: String,
    price: String,
    side: String,
    size: Option<String>,
    fee_rate_bps: Option<Box<RawValue>>,
}
fn parse<T: DeserializeOwned>(raw: &RawValue) -> Result<T> {
    serde_json::from_str(raw.get()).map_err(|_| Error::Field("market stream JSON"))
}
fn price(value: &str) -> Result<Price> {
    require(value.len() <= 40, "stream price length")?;
    Price::from_decimal_str(value).map_err(|_| Error::Field("stream price"))
}
fn size(value: &str) -> Result<i64> {
    require(value.len() <= 40, "stream size length")?;
    Micros::from_decimal_str(value)
        .map(|v| v.micros())
        .map_err(|_| Error::Field("stream size"))
}
pub(crate) fn timestamp(value: &str) -> Result<u64> {
    require(
        !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit()),
        "stream timestamp",
    )?;
    let n = value
        .parse::<u64>()
        .map_err(|_| Error::Field("stream timestamp"))?;
    require(
        n > 0 && n.checked_mul(1_000_000).is_some(),
        "stream timestamp range",
    )?;
    Ok(n)
}
fn selected(state: &BookTracker, market: &str, asset: &str) -> Result<bool> {
    let id: [u8; 32] = hex::decode(
        market
            .strip_prefix("0x")
            .ok_or(Error::Field("stream market"))?,
    )
    .map_err(|_| Error::Field("stream market"))?
    .try_into()
    .map_err(|_| Error::Field("stream market"))?;
    require(
        asset.len() <= 78 && !asset.starts_with('0'),
        "stream asset encoding",
    )?;
    let asset = InstrumentId::from_decimal_str(asset).map_err(|_| Error::Field("stream asset"))?;
    if asset.bytes() != state.binding.instrument {
        return Ok(false);
    }
    require(id == state.binding.condition, "stream condition mismatch")?;
    Ok(true)
}
pub(crate) fn levels(values: Vec<Level>) -> Result<Vec<BookLevel>> {
    require(values.len() <= BOOK_SIDE_LIMIT, "stream depth bound")?;
    values
        .into_iter()
        .map(|v| {
            Ok((
                price(&v.price)?,
                Qty::new(size(&v.size)?).map_err(|_| Error::Field("stream snapshot size"))?,
            ))
        })
        .collect()
}
fn depth_error(error: pm_types::BookError) -> Error {
    use pm_types::BookError::*;
    Error::Field(match error {
        SnapshotRequired => "depth snapshot required",
        Timestamp => "depth timestamp regression",
        Level => "depth invalid level",
        Duplicate => "depth duplicate level",
        Capacity => "depth capacity",
        Crossed => "depth crossed",
    })
}
fn hash(value: Option<String>) -> Result<Option<String>> {
    if let Some(s) = &value {
        require(
            !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic()),
            "stream hash",
        )?;
    }
    Ok(value)
}
fn hint(value: Option<&str>, bid: bool, actual: Option<BookLevel>) -> Result<()> {
    if let Some(value) = value {
        let n = Micros::from_decimal_str(value)
            .map_err(|_| Error::Field("stream best price"))?
            .micros();
        let expected = if (bid && n == 0) || (!bid && n == 1_000_000) {
            None
        } else {
            Some(price(value)?.pips())
        };
        require(
            expected == actual.map(|(p, _)| p.pips()),
            "stream best price mismatch",
        )?;
    }
    Ok(())
}
fn optional(value: Option<&str>, version: u8) -> Option<&str> {
    value.filter(|s| version == 1 || !s.is_empty())
}
fn side(value: &str, version: u8) -> Result<Side> {
    if value == "BUY" || (version == 2 && value.eq_ignore_ascii_case("BUY")) {
        Ok(Side::Buy)
    } else if value == "SELL" || (version == 2 && value.eq_ignore_ascii_case("SELL")) {
        Ok(Side::Sell)
    } else {
        Err(Error::Field("stream side"))
    }
}
fn message(state: &mut BookTracker, raw: &RawValue, facts: &mut Vec<MarketFact>) -> Result<()> {
    let version = state.binding.version;
    match parse::<Header>(raw)?.event_type.as_str() {
        "book" => {
            let v: Snapshot = parse(raw)?;
            if selected(state, &v.market, &v.asset_id)? {
                let at = timestamp(&v.timestamp)?;
                let bids = levels(v.bids)?;
                let asks = levels(v.asks)?;
                state.book.snapshot(at, &bids, &asks).map_err(depth_error)?;
                state.source_hash = hash(v.hash)?;
                state.observe_book();
                facts.push(MarketFact::Snapshot { at, bids, asks });
                if version == 2 {
                    let value = v.tick_size.as_deref().map(parse::<String>).transpose()?;
                    if let Some(value) = optional(value.as_deref(), version) {
                        let pips = price(value)?.pips();
                        require([1, 10, 100, 1000].contains(&pips), "stream tick")?;
                        state.tick_pips = Some(pips);
                        facts.push(MarketFact::Tick { at, pips });
                    }
                }
            }
        }
        "price_change" => {
            let v: Changes = parse(raw)?;
            require(
                !v.price_changes.is_empty() && v.price_changes.len() <= BOOK_SIDE_LIMIT,
                "stream changes bound",
            )?;
            let at = timestamp(&v.timestamp)?;
            let mut updates = Vec::new();
            let mut last = None;
            for c in &v.price_changes {
                if selected(state, &v.market, &c.asset_id)? {
                    let side = side(&c.side, version)?;
                    updates.push(BookUpdate {
                        side,
                        price: price(&c.price)?,
                        size_micros: size(&c.size)?,
                    });
                    last = Some(c);
                }
            }
            if let Some(c) = last {
                state.book.changes(at, &updates).map_err(depth_error)?;
                hint(
                    optional(c.best_bid.as_deref(), version),
                    true,
                    state.book.best_bid(),
                )?;
                hint(
                    optional(c.best_ask.as_deref(), version),
                    false,
                    state.book.best_ask(),
                )?;
                state.source_hash = hash(c.hash.clone())?;
                state.observe_book();
                facts.push(MarketFact::Changes { at, updates });
            }
        }
        "tick_size_change" => {
            let v: Tick = parse(raw)?;
            if selected(state, &v.market, &v.asset_id)? {
                let at = timestamp(&v.timestamp)?;
                if let Some(old) = optional(v.old_tick_size.as_deref(), version) {
                    price(old)?;
                }
                let tick = price(&v.new_tick_size)?.pips();
                require([1, 10, 100, 1000].contains(&tick), "stream tick")?;
                state.tick_pips = Some(tick);
                facts.push(MarketFact::Tick { at, pips: tick });
            }
        }
        "last_trade_price" => {
            let v: Trade = parse(raw)?;
            if selected(state, &v.market, &v.asset_id)? {
                let side = side(&v.side, version)?;
                let size = optional(v.size.as_deref(), version)
                    .map(|q| Qty::new(size(q)?).map_err(|_| Error::Field("stream trade size")))
                    .transpose()?;
                let at = timestamp(&v.timestamp)?;
                let p = price(&v.price)?.pips();
                if state.last_trade.is_none_or(|(old, _)| at >= old) {
                    state.last_trade = Some((at, p));
                    state.trade_fees.push(
                        v.fee_rate_bps
                            .as_deref()
                            .and_then(|raw| crate::parse::decimal(raw).ok())
                            .and_then(|value| value.parse::<u32>().ok()),
                    );
                    facts.push(MarketFact::Trade {
                        at,
                        side,
                        price: Price::new(p),
                        size,
                    });
                }
            }
        }
        _ => return Err(Error::Field("unknown market stream event")),
    }
    Ok(())
}
pub(crate) fn apply(state: &mut BookTracker, text: &str) -> Result<Vec<MarketFact>> {
    let values: Vec<Box<RawValue>> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).map_err(|_| Error::Field("stream batch"))?
    } else {
        vec![serde_json::from_str(text).map_err(|_| Error::Field("stream message"))?]
    };
    require(
        !values.is_empty() && values.len() <= 64,
        "stream batch bound",
    )?;
    let mut facts = Vec::new();
    for value in values {
        message(state, &value, &mut facts)?;
    }
    Ok(facts)
}
