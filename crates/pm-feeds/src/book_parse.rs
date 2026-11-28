//! Raw API schemas are validated here; exact numeric values enter the pure book.
use crate::{require, BookTracker, Error, Result};
use pm_types::{BookLevel, BookUpdate, InstrumentId, Micros, Price, Qty, Side, BOOK_SIDE_LIMIT};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct Header {
    event_type: String,
}
#[derive(Deserialize)]
struct Level {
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
fn timestamp(value: &str) -> Result<u64> {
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
fn levels(values: Vec<Level>) -> Result<Vec<BookLevel>> {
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
fn message(state: &mut BookTracker, raw: &RawValue) -> Result<()> {
    match parse::<Header>(raw)?.event_type.as_str() {
        "book" => {
            let v: Snapshot = parse(raw)?;
            if selected(state, &v.market, &v.asset_id)? {
                state
                    .book
                    .snapshot(timestamp(&v.timestamp)?, &levels(v.bids)?, &levels(v.asks)?)
                    .map_err(|_| Error::Field("stream snapshot"))?;
                state.source_hash = hash(v.hash)?;
                state.observe_book();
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
                    let side = match c.side.as_str() {
                        "BUY" => Side::Buy,
                        "SELL" => Side::Sell,
                        _ => return Err(Error::Field("stream side")),
                    };
                    updates.push(BookUpdate {
                        side,
                        price: price(&c.price)?,
                        size_micros: size(&c.size)?,
                    });
                    last = Some(c);
                }
            }
            if let Some(c) = last {
                state
                    .book
                    .changes(at, &updates)
                    .map_err(|_| Error::Field("stream changes"))?;
                hint(c.best_bid.as_deref(), true, state.book.best_bid())?;
                hint(c.best_ask.as_deref(), false, state.book.best_ask())?;
                state.source_hash = hash(c.hash.clone())?;
                state.observe_book();
            }
        }
        "tick_size_change" => {
            let v: Tick = parse(raw)?;
            if selected(state, &v.market, &v.asset_id)? {
                timestamp(&v.timestamp)?;
                if let Some(old) = v.old_tick_size {
                    price(&old)?;
                }
                let tick = price(&v.new_tick_size)?.pips();
                require([1, 10, 100, 1000].contains(&tick), "stream tick")?;
                state.tick_pips = Some(tick);
            }
        }
        "last_trade_price" => {
            let v: Trade = parse(raw)?;
            if selected(state, &v.market, &v.asset_id)? {
                require(
                    ["BUY", "SELL"].contains(&v.side.as_str()),
                    "stream trade side",
                )?;
                if let Some(q) = v.size {
                    require(size(&q)? > 0, "stream trade size")?;
                }
                let at = timestamp(&v.timestamp)?;
                let p = price(&v.price)?.pips();
                if state.last_trade.is_none_or(|(old, _)| at >= old) {
                    state.last_trade = Some((at, p));
                }
            }
        }
        _ => return Err(Error::Field("unknown market stream event")),
    }
    Ok(())
}
pub(crate) fn apply(state: &mut BookTracker, text: &str) -> Result<()> {
    let values: Vec<Box<RawValue>> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).map_err(|_| Error::Field("stream batch"))?
    } else {
        vec![serde_json::from_str(text).map_err(|_| Error::Field("stream message"))?]
    };
    require(
        !values.is_empty() && values.len() <= 64,
        "stream batch bound",
    )?;
    for value in values {
        message(state, &value)?;
    }
    Ok(())
}
