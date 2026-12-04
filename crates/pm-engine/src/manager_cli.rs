//! Compare inputs from the current Manager without opening a strategy ledger.
use crate::{Error, Result};
use pm_feeds::{ManagerDepth, ManagerFeed, ManagerSeries};
use serde_json::json;
use std::path::Path;

fn summary(depth: Option<ManagerDepth>) -> Option<serde_json::Value> {
    depth.map(|depth| {
        let level = |(p, q): pm_types::BookLevel| (p.pips(), q.micros());
        json!({"sequence":depth.sequence,"received_at_ms":depth.received_at_ms,
            "best_bid":depth.book.best_bid().map(level),"best_ask":depth.book.best_ask().map(level)})
    })
}

pub(super) fn run(socket: &Path, args: &[&str]) -> Result<String> {
    let series = match args {
        ["BTC5"] => ManagerSeries::Btc5,
        ["ETH5"] => ManagerSeries::Eth5,
        _ => return Err(Error::Invalid("paper-manager-input SOCKET BTC5|ETH5")),
    };
    let mut feed = ManagerFeed::new(socket);
    let revision = feed.wait_for_update(None, 0)?;
    let window = crate::transport::timestamp()?
        .checked_div(300)
        .unwrap_or_default()
        .saturating_mul(300);
    let Some(market) = feed.market(series, window)? else {
        return Ok(serde_json::to_string(
            &json!({"status":"market_missing","series": series.name(),"window": window,"revision": revision}),
        )?);
    };
    let up = feed.book(&market.up_token)?;
    let down = feed.book(&market.down_token)?;
    let now_ms = pm_venue::wall_time_ns()?
        .checked_div(1_000_000)
        .unwrap_or_default();
    let both_fresh = now_ms
        .checked_div(300_000)
        .unwrap_or_default()
        .saturating_mul(300)
        == window
        && up.as_ref().is_some_and(|book| book.fresh(now_ms))
        && down.as_ref().is_some_and(|book| book.fresh(now_ms));
    let up_depth = summary(feed.depth(&market.up_token, now_ms)?);
    let down_depth = summary(feed.depth(&market.down_token, now_ms)?);
    Ok(serde_json::to_string(
        &json!({"status":if both_fresh {"ready"} else {"source_hold"},
        "series":series.name(),"window":window,"revision":revision,"observed_at_ms":now_ms,
        "market":market,"up":up,"down":down,"up_depth":up_depth,"down_depth":down_depth}),
    )?)
}
