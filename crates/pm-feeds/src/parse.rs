//! Gamma schema parsing keeps exact decimal lexemes and rejects ambiguous routing.
use crate::{
    market::window_start, require, Error, MarketBinding, MarketData, Result, Route, BODY_LIMIT,
};
use pm_types::{InstrumentId, Price, Qty, TypesError};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(untagged)]
enum Array {
    Text(String),
    Values([String; 2]),
}
impl Array {
    fn values(self) -> Result<[String; 2]> {
        match self {
            Self::Values(v) => Ok(v),
            Self::Text(s) => serde_json::from_str(&s).map_err(|_| Error::Field("market array")),
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMarket {
    id: String,
    slug: String,
    condition_id: String,
    version: String,
    outcomes: Array,
    outcome_prices: Array,
    clob_token_ids: Option<Array>,
    position_ids: Option<Array>,
    neg_risk: bool,
    order_price_min_tick_size: Box<RawValue>,
    order_min_size: Box<RawValue>,
    end_date: String,
    closed_time: Option<String>,
    active: bool,
    accepting_orders: bool,
    enable_order_book: bool,
    closed: bool,
}
pub(crate) fn decimal(value: &RawValue) -> Result<String> {
    let text = value.get();
    let text = if text.starts_with('"') {
        serde_json::from_str(text).map_err(|_| Error::Field("market decimal"))?
    } else {
        text.to_owned()
    };
    require(
        !text.is_empty() && text.len() <= 80,
        "market decimal length",
    )?;
    Ok(text)
}
fn instrument(value: &str) -> Result<[u8; 32]> {
    require(
        value.len() <= 78 && !value.starts_with('0'),
        "market instrument encoding",
    )?;
    InstrumentId::from_decimal_str(value)
        .map(InstrumentId::bytes)
        .map_err(|_| Error::Field("market instrument"))
}
pub(crate) fn probability(value: &str) -> Result<u64> {
    require(
        !value.is_empty() && value.len() <= 80,
        "market probability length",
    )?;
    let amount = match Qty::from_decimal_str(value) {
        Ok(q) => u64::try_from(q.micros()).map_err(|_| Error::Field("market probability"))?,
        Err(TypesError::Zero) => 0,
        Err(_) => return Err(Error::Field("market probability")),
    };
    require(amount <= 1_000_000, "market probability range")?;
    Ok(amount)
}
pub(crate) fn date(value: &str) -> Result<u64> {
    require(value.len() <= 40, "market date length")?;
    if let Some((_, fraction)) = value.split_once('.') {
        require(
            fraction.bytes().take_while(u8::is_ascii_digit).count() <= 9,
            "market date precision",
        )?;
    }
    let canonical = if let Some(prefix) = value
        .strip_suffix("+00")
        .filter(|p| p.as_bytes().get(10) == Some(&b' '))
    {
        format!("{}+00:00", prefix.replacen(' ', "T", 1))
    } else {
        value.to_owned()
    };
    require(
        canonical.as_bytes().get(17..19) != Some(b"60"),
        "market leap second",
    )?;
    let time =
        time::OffsetDateTime::parse(&canonical, &time::format_description::well_known::Rfc3339)
            .map_err(|_| Error::Field("market date"))?;
    let nanos = u64::try_from(time.unix_timestamp_nanos())
        .ok()
        .filter(|n| *n > 0)
        .ok_or(Error::Field("market date range"))?;
    Ok(nanos)
}
pub fn parse_market(body: &[u8], binding: &MarketBinding) -> Result<MarketData> {
    binding.validate()?;
    let data = decode(body, &binding.outcome)?;
    data.validate(binding)?;
    Ok(data)
}
pub(crate) fn decode(body: &[u8], outcome: &str) -> Result<MarketData> {
    require(body.len() <= BODY_LIMIT, "market body bound")?;
    let raw: RawMarket = serde_json::from_slice(body).map_err(|_| Error::Field("market JSON"))?;
    let labels = raw.outcomes.values()?;
    let (route, ids) = match raw.version.as_str() {
        "v1" => (
            if raw.neg_risk {
                Route::NegRiskCtf
            } else {
                Route::Ctf
            },
            raw.clob_token_ids,
        ),
        "v2" => (Route::PositionManager, raw.position_ids),
        _ => return Err(Error::Field("unsupported market version")),
    };
    let ids = ids
        .ok_or(Error::Field("missing market instruments"))?
        .values()?;
    let selected = labels
        .iter()
        .position(|s| s == outcome)
        .ok_or(Error::Field("missing desired outcome"))?;
    let prices = raw.outcome_prices.values()?;
    let condition = hex::decode(
        raw.condition_id
            .strip_prefix("0x")
            .ok_or(Error::Field("market condition prefix"))?,
    )
    .map_err(|_| Error::Field("market condition"))?
    .try_into()
    .map_err(|_| Error::Field("market condition width"))?;
    let data = MarketData {
        id: raw.id,
        start_ns: window_start(&raw.slug),
        slug: raw.slug,
        condition,
        route,
        labels,
        instruments: [instrument(&ids[0])?, instrument(&ids[1])?],
        prices_micros: [probability(&prices[0])?, probability(&prices[1])?],
        selected: u8::try_from(selected).map_err(|_| Error::Field("market selection"))?,
        tick_pips: Price::from_decimal_str(&decimal(&raw.order_price_min_tick_size)?)
            .map_err(|_| Error::Field("market tick"))?
            .pips(),
        minimum_micros: Qty::from_decimal_str(&decimal(&raw.order_min_size)?)
            .map_err(|_| Error::Field("market minimum"))?
            .micros(),
        end_ns: date(&raw.end_date)?,
        closed_at_ns: raw.closed_time.as_deref().map(date).transpose()?,
        active: raw.active,
        accepting: raw.accepting_orders,
        order_book: raw.enable_order_book,
        closed: raw.closed,
    };
    Ok(data)
}
