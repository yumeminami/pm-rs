//! Offline BTC5 opening and share hedge comparison. All inputs come from the batch.
use crate::{require, strategy_cli, strategy_decision_cli, Error, Result};
use pm_oms::strategy::{
    btc5_opening_prices, btc5_opening_prices_with_cost_cap, btc5_share_hedge, size_btc5_opening,
    Book, HedgeAsk, HedgeDepth, HedgeParams, OpeningLimits, OpeningMarket, OpeningPrices,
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
    pair_cost_cap_pips: Option<u32>,
    sizing: Option<Sizing>,
    hedge: Option<Hedge>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Market {
    window_start: u64,
    up_micros: i64,
    down_micros: i64,
    spent_picos: i64,
}

impl From<Market> for OpeningMarket {
    fn from(m: Market) -> Self {
        Self {
            window_start: m.window_start,
            up_micros: m.up_micros,
            down_micros: m.down_micros,
            spent_picos: m.spent_picos,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hedge {
    market: Market,
    outcome: strategy_decision_cli::Outcome,
    received_at_ms: u64,
    event_at_ms: u64,
    asks: Vec<(u32, i64)>,
    has_working_orders: bool,
    minimum_micros: i64,
    fee_rate_ppm: u32,
    window_loss_cap_micros: i64,
    defensive_loss_cap_micros: Option<i64>,
}

impl Hedge {
    fn evaluate(self, now_ms: u64, tick_pips: u32) -> Result<serde_json::Value> {
        let asks: Vec<_> = self
            .asks
            .into_iter()
            .map(|(price_pips, shares_micros)| HedgeAsk {
                price_pips,
                shares_micros,
            })
            .collect();
        let quote = btc5_share_hedge(
            self.market.into(),
            HedgeDepth {
                outcome: self.outcome.into(),
                received_at_ms: self.received_at_ms,
                event_at_ms: self.event_at_ms,
                asks: &asks,
            },
            now_ms,
            self.has_working_orders,
            HedgeParams {
                tick_pips,
                minimum_micros: self.minimum_micros,
                fee_rate_ppm: self.fee_rate_ppm,
                window_loss_cap_micros: self.window_loss_cap_micros,
                defensive_loss_cap_micros: self.defensive_loss_cap_micros,
            },
        )
        .map_err(|_| Error::Invalid("BTC5 hedge inputs"))?;
        Ok(quote.map_or(serde_json::Value::Null, |q| {
            json!({
                "outcome": format!("{:?}", q.outcome), "limit_pips": q.limit_pips,
                "shares_micros": q.shares_micros, "cost_cap_micros": q.cost_cap_micros,
                "full_fill_floor_picos": q.full_fill_floor_picos, "defensive": q.defensive,
            })
        }))
    }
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
        let markets: Vec<_> = self.markets.into_iter().map(OpeningMarket::from).collect();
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
                let up = case.up.map(Book::from).unwrap_or_default();
                let down = case.down.map(Book::from).unwrap_or_default();
                match case.pair_cost_cap_pips {
                    None => btc5_opening_prices(up, down, case.tick_pips, case.now_ms, fair),
                    Some(cap) => btc5_opening_prices_with_cost_cap(
                        up,
                        down,
                        case.tick_pips,
                        case.now_ms,
                        fair,
                        cap,
                    ),
                }
            })
            .transpose()
            .map_err(|_| Error::Invalid("BTC5 opening tick or fair value"))?
            .flatten();
        let prices_pips = selected.map(|pair| [pair.up_pips, pair.down_pips]);
        let mut output = serde_json::Map::new();
        output.insert("id".into(), json!(case.id));
        output.insert("prices_pips".into(), json!(prices_pips));
        if let Some(sizing) = case.sizing {
            let result = match selected {
                Some(prices) => sizing.evaluate(prices)?,
                None => serde_json::Value::Null,
            };
            output.insert("sizing".into(), result);
        }
        if let Some(hedge) = case.hedge {
            output.insert("hedge".into(), hedge.evaluate(case.now_ms, case.tick_pips)?);
        }
        cases.push(output);
    }
    Ok(serde_json::to_string(
        &json!({"version": 1, "cases": cases}),
    )?)
}
