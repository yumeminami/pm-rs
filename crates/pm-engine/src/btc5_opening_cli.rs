//! Offline BTC5 opening comparison. All inputs come from the batch.
use crate::{require, strategy_cli, strategy_decision_cli, Error, Result};
use pm_oms::strategy::{
    btc5_opening_prices, size_btc5_opening, Book, OpeningLimits, OpeningMarket, OpeningPrices,
    OpeningReservation,
};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bbo {
    bid_pips: Option<u32>,
    ask_pips: Option<u32>,
    observed_at_ms: u64,
}

impl From<Bbo> for Book {
    fn from(bbo: Bbo) -> Self {
        Self {
            bid_pips: bbo.bid_pips,
            ask_pips: bbo.ask_pips,
            depth_at_ms: Some(bbo.observed_at_ms),
            ..Self::default()
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    now_ms: u64,
    tick_pips: u32,
    up: Option<Bbo>,
    down: Option<Bbo>,
    fair_up_ppt: Option<i64>,
    sizing: Option<Sizing>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Market {
    window_start: u64,
    up_micros: i64,
    down_micros: i64,
    spent_picos: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reservation {
    market: usize,
    outcome: strategy_decision_cli::Outcome,
    quantity_micros: i64,
    cost_picos: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sizing {
    markets: Vec<Market>,
    reservations: Vec<Reservation>,
    opening_market: usize,
    realized_micros: i64,
    portfolio: strategy_decision_cli::Limits,
    cumulative_loss_micros: i64,
    window_loss_micros: i64,
    desired_micros: i64,
    minimum_micros: i64,
}

impl Sizing {
    fn evaluate(self, prices: OpeningPrices) -> Result<serde_json::Value> {
        require(
            self.markets.len() <= 128 && self.reservations.len() <= 512,
            "BTC5 sizing portfolio bound",
        )?;
        let markets: Vec<_> = self
            .markets
            .into_iter()
            .map(|m| OpeningMarket {
                window_start: m.window_start,
                up_micros: m.up_micros,
                down_micros: m.down_micros,
                spent_picos: m.spent_picos,
            })
            .collect();
        let reservations: Vec<_> = self
            .reservations
            .into_iter()
            .map(|r| OpeningReservation {
                market: r.market,
                outcome: r.outcome.into(),
                quantity_micros: r.quantity_micros,
                cost_picos: r.cost_picos,
            })
            .collect();
        let size = size_btc5_opening(
            prices,
            &markets,
            &reservations,
            self.opening_market,
            self.realized_micros,
            OpeningLimits {
                portfolio: self.portfolio.into(),
                cumulative_loss_micros: self.cumulative_loss_micros,
                window_loss_micros: self.window_loss_micros,
                desired_micros: self.desired_micros,
                minimum_micros: self.minimum_micros,
            },
        )
        .map_err(|_| Error::Invalid("BTC5 opening size inputs"))?;
        Ok(size.map_or(serde_json::Value::Null, |s| {
            json!({
                "quantity_micros":s.quantity_micros,
                "reserved_micros":[s.up_reserved_micros, s.down_reserved_micros]
            })
        }))
    }
}

pub(super) fn run(path: &Path, args: &[&str]) -> Result<String> {
    require(args.is_empty(), "strategy-btc5-opening INPUT.json")?;
    let input: strategy_cli::Batch<Case> = strategy_cli::read(path)?;
    let mut cases = Vec::with_capacity(input.cases.len());
    for case in input.cases {
        require(
            !case.id.is_empty() && case.id.len() <= 64,
            "strategy case id",
        )?;
        let selected = case
            .fair_up_ppt
            .map(|fair| {
                btc5_opening_prices(
                    case.up.map(Book::from).unwrap_or_default(),
                    case.down.map(Book::from).unwrap_or_default(),
                    case.tick_pips,
                    case.now_ms,
                    fair,
                )
            })
            .transpose()
            .map_err(|_| Error::Invalid("BTC5 opening tick or fair value"))?
            .flatten();
        let prices_pips = selected.map(|pair| [pair.up_pips, pair.down_pips]);
        let output = if let Some(sizing) = case.sizing {
            let result = match selected {
                Some(prices) => sizing.evaluate(prices)?,
                None => serde_json::Value::Null,
            };
            json!({"id": case.id, "prices_pips": prices_pips, "sizing": result})
        } else {
            json!({"id": case.id, "prices_pips": prices_pips})
        };
        cases.push(output);
    }
    Ok(serde_json::to_string(
        &json!({"version": 1, "cases": cases}),
    )?)
}
