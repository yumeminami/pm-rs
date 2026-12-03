//! Offline BTC5 opening price comparison. All inputs come from the batch.
use crate::{require, strategy_cli, Error, Result};
use pm_oms::strategy::{btc5_opening_prices, Book};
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
        cases.push(json!({"id": case.id, "prices_pips": prices_pips}));
    }
    Ok(serde_json::to_string(
        &json!({"version": 1, "cases": cases}),
    )?)
}
