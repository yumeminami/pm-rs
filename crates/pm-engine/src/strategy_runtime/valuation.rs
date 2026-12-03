//! Shared valuation and timestamped maker fallback for both execution adapters.
//! Missing depth yields an unavailable valuation. The cache keeps successful model
//! evidence without manufacturing freshness or changing model thresholds.
//! Recovery rebuilds it from existing recorded valuations.
use super::{config::Market, policy, Valuation};
use crate::Result;
use pm_oms::strategy as s;
use std::collections::BTreeMap;

impl Valuation {
    pub(super) fn retry_depth(&self) -> bool {
        matches!(self.reason.as_str(), "paired_book_coverage" | "MissingBook")
    }

    pub(crate) fn retry_spot(&self) -> bool {
        matches!(self.reason.as_str(), "SigmaStale" | "Spot" | "SigmaGap")
    }
}

#[derive(Clone, Default)]
pub struct QuoteValues(BTreeMap<u64, (u64, Valuation)>);

impl QuoteValues {
    pub fn record(&mut self, now: u64, values: &[Valuation]) {
        self.0.retain(|market, (at, _)| {
            now.saturating_sub(*at) <= s::QUOTE_GRACE_MS
                && values.iter().any(|v| v.market == *market)
        });
        for v in values.iter().filter(|v| v.fair_value_ppt.is_some()) {
            self.0.insert(v.market, (now, v.clone()));
        }
    }

    pub fn get(&self, market: u64, now: u64) -> Option<(u64, i64)> {
        let (at, v) = self.0.get(&market)?;
        (*at <= now && now.saturating_sub(*at) <= s::QUOTE_GRACE_MS)
            .then_some((*at, v.fair_value_ppt?))
    }

    pub fn fence(&mut self, market: Option<u64>) {
        if let Some(market) = market {
            self.0.remove(&market);
        } else {
            self.0.clear();
        }
    }
}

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
    let Some((bid, ask)) = book.bid_pips.zip(book.ask_pips) else {
        v.reason = "MissingBook".into();
        return Ok(v);
    };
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
            v.fair_value_ppt = Some(policy(s::shrink(model.probability_ppt, bid, ask, shrink))?);
            v.probability_ppt = Some(model.probability_ppt);
            v.reference_micros = Some(model.reference_micros);
            v.spot_micros = Some(model.spot_micros);
            v.sigma_ppt = Some(model.sigma_ppt);
            v.reason = "ready".into();
        }
    }
    Ok(v)
}
