//! CLOB REST trade rows: resolve a maker allocation before interpreting its side.
//! New APIs prefix trade statuses; both explicit spelling sets are recognized.
//! Missing fees remain missing. Never turn a fee-rate hint into an asset debit.
use crate::{require, Error, Result};
use pm_ledger::Settlement;
use pm_types::{InstrumentId, Price, Qty, Side, UnixSeconds};
use serde::Deserialize;

const MAX_BODY: usize = 1_048_576;
const MAX_ROWS: usize = 1000;

pub struct ExpectedOrder<'a> {
    pub hash: [u8; 32],
    pub owner: &'a str,
    pub wallet: [u8; 20],
    pub instrument: InstrumentId,
    pub side: Side,
}

/// Gross fill evidence only. Actual collateral transfers and charged fees must
/// be resolved separately before constructing a pm_ledger::Execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrossFill {
    pub trade_id: String,
    pub order_hash: [u8; 32],
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub quantity: Qty,
    pub settlement: Settlement,
    pub match_time: UnixSeconds,
    pub fee_rate_hint: Option<String>,
    pub transaction: Option<[u8; 32]>,
}

#[derive(Debug)]
pub struct TradePage {
    pub fills: Vec<GrossFill>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    limit: usize,
    count: usize,
    next_cursor: String,
    data: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    id: String,
    market: Option<String>,
    taker_order_id: String,
    asset_id: String,
    side: String,
    size: String,
    price: String,
    status: String,
    match_time: String,
    owner: String,
    maker_address: String,
    trader_side: String,
    fee_rate_bps: Option<String>,
    transaction_hash: Option<String>,
    #[serde(default)]
    maker_orders: Vec<Maker>,
}
#[derive(Deserialize)]
struct Maker {
    order_id: String,
    owner: String,
    maker_address: String,
    asset_id: String,
    side: String,
    matched_amount: String,
    price: String,
    fee_rate_bps: Option<String>,
}

fn bytes<const N: usize>(text: &str) -> Result<[u8; N]> {
    hex::decode(text.strip_prefix("0x").ok_or(Error::Field("hex prefix"))?)
        .map_err(|_| Error::Field("hex bytes"))?
        .try_into()
        .map_err(|_| Error::Field("hex length"))
}
fn stage(text: &str) -> Result<Settlement> {
    match text {
        "MATCHED"
        | "MINED"
        | "RETRYING"
        | "MATCHED_NOT_BROADCASTED"
        | "TRADE_STATUS_MATCHED"
        | "TRADE_STATUS_MINED"
        | "TRADE_STATUS_RETRYING"
        | "TRADE_STATUS_MATCHED_NOT_BROADCASTED" => Ok(Settlement::Provisional),
        "CONFIRMED" | "TRADE_STATUS_CONFIRMED" => Ok(Settlement::Final),
        "FAILED" | "TRADE_STATUS_FAILED" => Ok(Settlement::Reversed),
        _ => Err(Error::Field("trade status")),
    }
}
pub(crate) fn ascii_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn numeric(text: &str) -> bool {
    !text.is_empty() && text.len() <= 32 && text.bytes().all(|b| b.is_ascii_digit())
}

fn allocation_price(text: &str, quantity: Qty) -> Result<Price> {
    if let Ok(price) = Price::from_decimal_str(text) {
        return Ok(price);
    }
    // REST can report the ratio of integer collateral to shares rather than
    // the signed tick. A pip projection is only for discovery and identity.
    // Permit the projection if it changes the fill value by at most one micro.
    let fraction = text.strip_prefix("0.").ok_or(Error::Field("price"))?;
    require(
        (5..=18).contains(&fraction.len()) && numeric(fraction),
        "price",
    )?;
    let invalid = || Error::Field("price arithmetic");
    let digits = u32::try_from(fraction.len()).map_err(|_| invalid())?;
    let scale = 10u128.pow(digits);
    let numerator = fraction
        .parse::<u128>()
        .map_err(|_| Error::Field("price"))?;
    let scaled = numerator.checked_mul(10_000).ok_or_else(invalid)?;
    let pips = scaled
        .checked_add(scale / 2)
        .and_then(|v| v.checked_div(scale))
        .ok_or_else(invalid)?;
    let difference = scaled.abs_diff(pips.checked_mul(scale).ok_or_else(invalid)?);
    let cash_error = difference
        .checked_mul(u128::from(quantity.micros().unsigned_abs()))
        .ok_or_else(invalid)?;
    require(
        (1..10_000).contains(&pips)
            && cash_error <= scale.checked_mul(10_000).ok_or_else(invalid)?,
        "price precision exceeds one micro of collateral",
    )?;
    Ok(Price::new(u32::try_from(pips).map_err(|_| invalid())?))
}

struct Allocation<'a> {
    owner: &'a str,
    wallet: &'a str,
    instrument: &'a str,
    side: &'a str,
    quantity: &'a str,
    price: &'a str,
    fee_rate: Option<&'a str>,
}
fn normalize(row: &Row, a: Allocation<'_>, expected: &ExpectedOrder<'_>) -> Result<GrossFill> {
    require(
        a.owner == expected.owner && bytes::<20>(a.wallet)? == expected.wallet,
        "trade ownership",
    )?;
    let instrument =
        InstrumentId::from_decimal_str(a.instrument).map_err(|_| Error::Field("instrument"))?;
    let side = match a.side {
        "BUY" => Side::Buy,
        "SELL" => Side::Sell,
        _ => return Err(Error::Field("side")),
    };
    require(
        instrument == expected.instrument && side == expected.side,
        "trade economics",
    )?;
    require(ascii_id(&row.id), "trade id")?;
    require(numeric(&row.match_time), "match time")?;
    let fee_rate = a.fee_rate.filter(|fee| !fee.is_empty());
    if let Some(fee) = fee_rate {
        require(numeric(fee), "fee rate hint")?;
    }
    let quantity = Qty::from_decimal_str(a.quantity).map_err(|_| Error::Field("quantity"))?;
    Ok(GrossFill {
        trade_id: row.id.clone(),
        order_hash: expected.hash,
        instrument,
        side,
        price: allocation_price(a.price, quantity)?,
        quantity,
        settlement: stage(&row.status)?,
        match_time: UnixSeconds::new(
            row.match_time
                .parse()
                .map_err(|_| Error::Field("match time"))?,
        ),
        fee_rate_hint: fee_rate.map(str::to_owned),
        transaction: match row.transaction_hash.as_deref() {
            None | Some("") => None,
            Some(text) => {
                let hash = bytes::<32>(text)?;
                (hash != [0; 32]).then_some(hash)
            }
        },
    })
}
fn selected(row: &Row, expected: &ExpectedOrder<'_>) -> Result<Option<GrossFill>> {
    require(row.maker_orders.len() <= MAX_ROWS, "maker allocation bound")?;
    match row.trader_side.as_str() {
        "TAKER" => {
            if bytes::<32>(&row.taker_order_id)? != expected.hash {
                return Ok(None);
            }
            normalize(
                row,
                Allocation {
                    owner: &row.owner,
                    wallet: &row.maker_address,
                    instrument: &row.asset_id,
                    side: &row.side,
                    quantity: &row.size,
                    price: &row.price,
                    fee_rate: row.fee_rate_bps.as_deref(),
                },
                expected,
            )
            .map(Some)
        }
        "MAKER" => {
            let mut result = None;
            for maker in &row.maker_orders {
                if bytes::<32>(&maker.order_id)? != expected.hash {
                    continue;
                }
                require(result.is_none(), "duplicate maker allocation")?;
                result = Some(normalize(
                    row,
                    Allocation {
                        owner: &maker.owner,
                        wallet: &maker.maker_address,
                        instrument: &maker.asset_id,
                        side: &maker.side,
                        quantity: &maker.matched_amount,
                        price: &maker.price,
                        fee_rate: maker.fee_rate_bps.as_deref(),
                    },
                    expected,
                )?);
            }
            Ok(result)
        }
        _ => Err(Error::Field("trader side")),
    }
}

fn decode(body: &[u8]) -> Result<Page> {
    require(body.len() <= MAX_BODY, "body bound")?;
    let page: Page = serde_json::from_slice(body).map_err(Error::Json)?;
    require(
        page.limit > 0
            && page.limit <= MAX_ROWS
            && page.data.len() <= page.limit
            && page.count == page.data.len(),
        "page count",
    )?;
    require(
        !page.next_cursor.is_empty()
            && page.next_cursor.len() <= 256
            && page.next_cursor.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
            }),
        "cursor",
    )?;
    Ok(page)
}
fn project(page: &Page, expected: &ExpectedOrder<'_>) -> Result<TradePage> {
    let mut fills: Vec<GrossFill> = Vec::new();
    for row in &page.data {
        if let Some(fill) = selected(row, expected)? {
            require(
                !fills.iter().any(|seen| seen.trade_id == fill.trade_id),
                "duplicate trade in page",
            )?;
            fills.push(fill);
        }
    }
    Ok(TradePage {
        fills,
        next_cursor: (page.next_cursor != "LTE=").then(|| page.next_cursor.clone()),
    })
}

pub fn parse_trades(body: &[u8], expected: &ExpectedOrder<'_>) -> Result<TradePage> {
    project(&decode(body)?, expected)
}

/// The caller validates one bounded query scope before fetching its response.
/// Decode once, preserving the single-order allocation and ownership checks.
pub(crate) fn parse_trade_batch(
    body: &[u8],
    expected: &[ExpectedOrder<'_>],
) -> Result<Vec<TradePage>> {
    let page = decode(body)?;
    expected.iter().map(|order| project(&page, order)).collect()
}

fn allocation(row: &Row, hash: &str, a: Allocation<'_>) -> Result<crate::TradeAllocation> {
    require(a.owner.is_empty() || ascii_id(a.owner), "allocation owner")?;
    let expected = ExpectedOrder {
        hash: bytes(hash)?,
        owner: a.owner,
        wallet: bytes(a.wallet)?,
        instrument: InstrumentId::from_decimal_str(a.instrument)
            .map_err(|_| Error::Field("allocation asset"))?,
        side: match a.side {
            "BUY" => Side::Buy,
            "SELL" => Side::Sell,
            _ => return Err(Error::Field("allocation side")),
        },
    };
    let owner_sha256 = pm_codec::sha256(a.owner.as_bytes());
    let f = normalize(row, a, &expected)?;
    Ok(crate::TradeAllocation {
        order_hash: f.order_hash,
        owner_sha256,
        wallet: expected.wallet,
        instrument: f.instrument.bytes(),
        buy: f.side == Side::Buy,
        trade: crate::DiscoveredTrade {
            trade_id: f.trade_id,
            transaction: f.transaction,
            quantity_micros: f.quantity.micros(),
            price_pips: f.price.pips(),
            match_time: f.match_time.seconds(),
            stage: match f.settlement {
                Settlement::Provisional => crate::TradeStage::Pending,
                Settlement::Final => crate::TradeStage::Confirmed,
                Settlement::Reversed => crate::TradeStage::Failed,
            },
        },
    })
}
pub(crate) fn asset_allocations(
    body: &[u8],
    condition: Option<[u8; 32]>,
) -> Result<(Vec<crate::TradeAllocation>, Option<String>)> {
    let page = decode(body)?;
    let mut all = Vec::new();
    for row in &page.data {
        if let Some(condition) = condition {
            let market = row.market.as_deref().ok_or(Error::Field("trade market"))?;
            require(bytes::<32>(market)? == condition, "trade market")?;
        }
        require(row.maker_orders.len() <= MAX_ROWS, "maker allocation bound")?;
        match row.trader_side.as_str() {
            "TAKER" => all.push(allocation(
                row,
                &row.taker_order_id,
                Allocation {
                    owner: &row.owner,
                    wallet: &row.maker_address,
                    instrument: &row.asset_id,
                    side: &row.side,
                    quantity: &row.size,
                    price: &row.price,
                    fee_rate: row.fee_rate_bps.as_deref(),
                },
            )?),
            "MAKER" => {
                require(
                    all.len().saturating_add(row.maker_orders.len())
                        <= crate::ASSET_ALLOCATION_LIMIT,
                    "asset allocation bound",
                )?;
                for m in &row.maker_orders {
                    all.push(allocation(
                        row,
                        &m.order_id,
                        Allocation {
                            owner: &m.owner,
                            wallet: &m.maker_address,
                            instrument: &m.asset_id,
                            side: &m.side,
                            quantity: &m.matched_amount,
                            price: &m.price,
                            fee_rate: m.fee_rate_bps.as_deref(),
                        },
                    )?);
                }
            }
            _ => return Err(Error::Field("trader side")),
        }
        require(
            all.len() <= crate::ASSET_ALLOCATION_LIMIT,
            "asset allocation bound",
        )?;
    }
    Ok((
        all,
        (page.next_cursor != "LTE=").then_some(page.next_cursor),
    ))
}
