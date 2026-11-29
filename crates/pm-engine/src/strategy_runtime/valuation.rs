//! One fair-value and shrink calculation for both execution adapters.
use super::{config::Market, policy, Valuation};
use crate::{Error, Result};
use pm_oms::strategy as s;
pub fn valuation(
    market: &Market,
    now: u64,
    shrink: i64,
    spot: &[(u64, i64)],
    twap: &[(u64, i64)],
    book: s::Book,
    held: Option<&str>,
) -> Result<Valuation> {
    let mut v = Valuation {
        market: market.id,
        fair_value_ppt: None,
        reason: "not_ready".into(),
        probability_ppt: None,
        reference_micros: None,
        spot_micros: None,
        sigma_ppt: None,
    };
    if let Some(reason) = held {
        v.reason = reason.into();
        return Ok(v);
    }
    let points = |raw: &[(u64, i64)]| {
        raw.iter()
            .map(|(at_ms, price_micros)| s::Point {
                at_ms: *at_ms,
                price_micros: *price_micros,
            })
            .collect::<Vec<_>>()
    };
    match s::fair_value(&points(spot), &points(twap), market.start_s, 300, now) {
        Err(e) => v.reason = format!("{e:?}"),
        Ok(model) => {
            v.fair_value_ppt = Some(policy(s::shrink(
                model.probability_ppt,
                book.bid_pips.ok_or(Error::Invalid("paired bid"))?,
                book.ask_pips.ok_or(Error::Invalid("paired ask"))?,
                shrink,
            ))?);
            v.probability_ppt = Some(model.probability_ppt);
            v.reference_micros = Some(model.reference_micros);
            v.spot_micros = Some(model.spot_micros);
            v.sigma_ppt = Some(model.sigma_ppt);
            v.reason = "ready".into();
        }
    }
    Ok(v)
}
