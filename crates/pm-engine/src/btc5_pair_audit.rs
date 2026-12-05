//! Read-only BTC5 complete-set pricing, using public executable ask depth.
use crate::{require, Error, Result};
use pm_feeds::{ManagerDepth, ManagerFeed, ManagerSeries};
use pm_types::{DepthBook, Price};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

const MAX_SNAPSHOT_AGE_MS: u64 = 2_000;
const MAX_SNAPSHOT_SKEW_MS: u64 = 250;

#[derive(Serialize)]
struct LegQuote {
    principal_micros: i64,
    estimated_fee_micros: i64,
    limit_pips: u32,
}

fn sum(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).ok_or(Error::Invalid("pair cost overflow"))
}

fn fee(shares: i64, pips: u32, rate_ppm: u32) -> Result<i64> {
    // The venue's fee formula, rounded up to a five-decimal cash increment.
    let numerator = u128::try_from(shares)
        .map_err(|_| Error::Invalid("pair fee quantity"))?
        .checked_mul(rate_ppm.into())
        .and_then(|n| n.checked_mul(pips.into()))
        .and_then(|n| n.checked_mul(10_000u32.saturating_sub(pips).into()))
        .ok_or(Error::Invalid("pair fee overflow"))?;
    let ticks = i64::try_from(numerator.div_ceil(1_000_000_000_000_000))
        .map_err(|_| Error::Invalid("pair fee overflow"))?;
    ticks
        .checked_mul(10)
        .ok_or(Error::Invalid("pair fee overflow"))
}

fn cost(shares: i64, price: Price, fee_rate_ppm: u32) -> Result<(i64, i64)> {
    let principal = pm_oms::sim::collateral(price, shares, true)
        .map_err(|_| Error::Invalid("pair notional"))?;
    Ok((principal, fee(shares, price.pips(), fee_rate_ppm)?))
}

fn walk(book: &DepthBook, shares: i64, fee_rate_ppm: u32) -> Result<Option<LegQuote>> {
    let mut remaining = shares;
    let mut principal = 0;
    let mut charges = 0;
    for (price, visible) in book.asks() {
        let quantity = remaining.min(visible.micros());
        let (notional, fee) = cost(quantity, price, fee_rate_ppm)?;
        principal = sum(principal, notional)?;
        charges = sum(charges, fee)?;
        remaining = remaining.saturating_sub(quantity);
        if remaining == 0 {
            return Ok(Some(LegQuote {
                principal_micros: principal,
                estimated_fee_micros: charges,
                limit_pips: price.pips(),
            }));
        }
    }
    Ok(None)
}

fn quote_total(up: &LegQuote, down: &LegQuote, allowance: i64) -> Result<i64> {
    sum(
        sum(
            sum(up.principal_micros, up.estimated_fee_micros)?,
            sum(down.principal_micros, down.estimated_fee_micros)?,
        )?,
        allowance,
    )
}

fn estimated_cost_at_limits(
    up: &LegQuote,
    down: &LegQuote,
    shares: i64,
    rate: u32,
    allowance: i64,
) -> Result<i64> {
    let (up_principal, up_fee) = cost(shares, Price::new(up.limit_pips), rate)?;
    let (down_principal, down_fee) = cost(shares, Price::new(down.limit_pips), rate)?;
    // Quote estimates use one rounded fee per level. Keep the explicit allowance
    // separate for actual per-fill rounding or additional charges at execution.
    sum(
        sum(sum(up_principal, up_fee)?, sum(down_principal, down_fee)?)?,
        allowance,
    )
}

fn coherent(up: &ManagerDepth, down: &ManagerDepth, observed_ms: u64) -> bool {
    [up, down].into_iter().all(|level| {
        level.received_at_ms <= observed_ms
            && observed_ms.saturating_sub(level.received_at_ms) <= MAX_SNAPSHOT_AGE_MS
    }) && up.received_at_ms.abs_diff(down.received_at_ms) <= MAX_SNAPSHOT_SKEW_MS
}

fn now_ms() -> Result<u64> {
    Ok(pm_venue::wall_time_ns()?
        .checked_div(1_000_000)
        .unwrap_or_default())
}

fn window(at_ms: u64) -> u64 {
    at_ms
        .checked_div(300_000)
        .unwrap_or_default()
        .saturating_mul(300)
}

pub(super) fn run(socket: &Path, args: &[&str]) -> Result<String> {
    let usage = "btc5-pair-audit SOCKET SHARES_MICROS MIN_PROFIT_MICROS COST_ALLOWANCE_MICROS";
    let [shares, min_profit, allowance] = args else {
        return Err(Error::Invalid(usage));
    };
    let amount = |v: &str| v.parse::<i64>().map_err(|_| Error::Invalid(usage));
    let (shares, min_profit, allowance) =
        (amount(shares)?, amount(min_profit)?, amount(allowance)?);
    require(
        shares > 0 && shares.checked_rem(10_000) == Some(0) && min_profit > 0 && allowance >= 0,
        "pair amount, positive profit floor, and cost allowance",
    )?;

    let window_start = window(now_ms()?);
    let held = |reason: &str| {
        json!({
            "series":"BTC5","window":window_start,"status":reason,"live_orders_allowed":false
        })
        .to_string()
    };
    let mut feed = ManagerFeed::new(socket);
    let Some(market) = feed.market(ManagerSeries::Btc5, window_start)? else {
        return Ok(held("market_missing"));
    };
    let Some(rate) = market.fee_rate_ppm else {
        return Ok(held("fee_schedule_missing"));
    };
    require(
        shares >= market.minimum_size_micros,
        "pair size below market minimum",
    )?;
    let (Some(up), Some(down)) = (
        feed.latest_depth(&market.up_token)?,
        feed.latest_depth(&market.down_token)?,
    ) else {
        return Ok(held("depth_missing"));
    };
    let observed = now_ms()?;
    if window(observed) != window_start || !coherent(&up, &down, observed) {
        return Ok(held("snapshots_stale_or_unaligned"));
    }
    let (Some(up_quote), Some(down_quote)) = (
        walk(&up.book, shares, rate)?,
        walk(&down.book, shares, rate)?,
    ) else {
        return Ok(held("insufficient_ask_depth"));
    };
    let quoted_cost = quote_total(&up_quote, &down_quote, allowance)?;
    let limit_cost =
        estimated_cost_at_limits(&up_quote, &down_quote, shares, rate, allowance)?.max(quoted_cost);
    let quoted_pnl = shares.saturating_sub(quoted_cost);
    let limit_pnl = shares.saturating_sub(limit_cost);
    let status = if limit_pnl >= min_profit {
        "positive_estimate_atomic_execution_unverified"
    } else if quoted_pnl >= min_profit {
        "slippage_erases_target_profit"
    } else {
        "profit_floor_not_met"
    };
    Ok(json!({
        "series":"BTC5","window":window_start,"status":status,"live_orders_allowed":false,
        "observed_at_ms":observed, "market_slug":market.slug, "shares_micros":shares,
        "up_depth_at_ms":up.received_at_ms, "down_depth_at_ms":down.received_at_ms,
        "taker_fee_rate_ppm":rate, "cost_allowance_micros":allowance, "min_profit_micros":min_profit,
        "up":up_quote, "down":down_quote, "payout_if_both_filled_micros":shares,
        "depth_cost_estimate_micros":quoted_cost, "pnl_at_snapshot_estimate_micros":quoted_pnl,
        "limit_cost_estimate_micros":limit_cost, "pnl_at_limits_estimate_micros":limit_pnl,
    }).to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pm_types::Qty;

    fn book(asks: &[(u32, i64)]) -> DepthBook {
        let levels = asks
            .iter()
            .map(|(p, q)| (Price::new(*p), Qty::new(*q).unwrap()))
            .collect::<Vec<_>>();
        let mut book = DepthBook::default();
        book.snapshot(1_000, &[], &levels).unwrap();
        book
    }

    #[test]
    fn minimum_payout_uses_both_sides_with_fees_and_extra_cost() {
        let size = 15_000_000;
        let rate = 50_000;
        let up = walk(&book(&[(4000, size)]), size, rate).unwrap().unwrap();
        let down = walk(&book(&[(5600, size)]), size, rate).unwrap().unwrap();
        assert_eq!(up.estimated_fee_micros, 180_000);
        assert_eq!(down.estimated_fee_micros, 184_800);
        assert_eq!(quote_total(&up, &down, 10_000).unwrap(), 14_774_800);
    }

    #[test]
    fn best_ask_spread_can_disappear_at_the_requested_size() {
        let size = 15_000_000;
        let rate = 50_000;
        let up_book = book(&[(4000, 7_000_000), (4800, 8_000_000)]);
        let up = walk(&up_book, size, rate).unwrap().unwrap();
        let down = walk(&book(&[(5600, size)]), size, rate).unwrap().unwrap();
        assert_eq!(up.limit_pips, 4800);
        assert!(quote_total(&up, &down, 0).unwrap() > size);
        assert!(walk(&up_book, 16_000_000, rate).unwrap().is_none());
    }

    #[test]
    fn better_price_levels_do_not_substitute_for_positive_limit_economics() {
        let size = 15_000_000;
        let rate = 50_000;
        let up = walk(&book(&[(4000, 14_000_000), (5000, 1_000_000)]), size, rate)
            .unwrap()
            .unwrap();
        let down = walk(&book(&[(5600, size)]), size, rate).unwrap().unwrap();
        assert!(quote_total(&up, &down, 10_000).unwrap() < 14_950_000);
        assert!(estimated_cost_at_limits(&up, &down, size, rate, 10_000).unwrap() > size);
    }

    #[test]
    fn rejects_skewed_or_stale_depth() {
        let depth = |at| ManagerDepth {
            sequence: 1,
            received_at_ms: at,
            book: DepthBook::default(),
        };
        assert!(coherent(&depth(1_000), &depth(1_250), 1_300));
        assert!(!coherent(&depth(1_000), &depth(1_251), 1_300));
        assert!(!coherent(&depth(1_000), &depth(1_250), 3_001));
        assert!(!coherent(&depth(1_000), &depth(1_250), 1_249));
    }
}
