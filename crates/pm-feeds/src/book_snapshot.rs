//! Read bounded public depth and validate the instrument and market binding.
use crate::{book_parse, http, require, Error, Result, FRAME_LIMIT};
use pm_types::{DepthBook, InstrumentId};
use serde::Deserialize;

#[derive(Deserialize)]
struct Snapshot {
    market: String,
    asset_id: String,
    timestamp: String,
    bids: Vec<book_parse::Level>,
    asks: Vec<book_parse::Level>,
}

pub fn read(origin: &str, instrument: InstrumentId, condition: [u8; 32]) -> Result<DepthBook> {
    fetch(
        &http::Endpoint::parse_for(origin, "clob.polymarket.com")?,
        instrument,
        condition,
    )
}

fn fetch(
    endpoint: &http::Endpoint,
    instrument: InstrumentId,
    condition: [u8; 32],
) -> Result<DepthBook> {
    let mut buffer = [0; 78];
    let token = instrument
        .write_decimal(&mut buffer)
        .map_err(|_| Error::Field("snapshot instrument"))?;
    let reply = http::fetch_path_bounded(
        endpoint,
        &format!("/book?token_id={token}"),
        None,
        FRAME_LIMIT,
    )?;
    require(reply.status == 200, "snapshot HTTP status")?;
    let raw: Snapshot =
        serde_json::from_slice(&reply.body).map_err(|_| Error::Field("snapshot JSON"))?;
    require(
        raw.asset_id == token && raw.market == format!("0x{}", hex::encode(condition)),
        "snapshot identity",
    )?;
    let mut book = DepthBook::default();
    book.snapshot(
        book_parse::timestamp(&raw.timestamp)?,
        &book_parse::levels(raw.bids)?,
        &book_parse::levels(raw.asks)?,
    )
    .map_err(|_| Error::Field("snapshot depth"))?;
    Ok(book)
}
