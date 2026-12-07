//! Price selection for a new, flat BTC5 Dual MM round.
use super::{Book, Error, Result, SCALE};
use crate::strategy::{add, mul, sub};
use core::cmp::Reverse;

const PIP_PPT: i128 = 100_000_000;
const FLOAT_TOLERANCE_PPT: i128 = 1_000;
const BTC5_OPEN_PAIR_LIMIT_PIPS: u32 = 9_900;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpeningPrices {
    pub up_pips: u32,
    pub down_pips: u32,
}

/// Select a maker price for each side. The caller supplies the current Up fair
/// value and is responsible for checking funds and possible one-sided fills.
pub fn btc5_opening_prices(
    up: Book,
    down: Book,
    tick_pips: u32,
    now_ms: u64,
    fair_up_ppt: i64,
) -> Result<Option<OpeningPrices>> {
    btc5_opening_prices_with_cost_cap(
        up,
        down,
        tick_pips,
        now_ms,
        fair_up_ppt,
        BTC5_OPEN_PAIR_LIMIT_PIPS,
    )
}

/// Use the usual Maker choices with an additional stricter combined cost limit.
pub fn btc5_opening_prices_with_cost_cap(
    up: Book,
    down: Book,
    tick_pips: u32,
    now_ms: u64,
    fair_up_ppt: i64,
    pair_limit_pips: u32,
) -> Result<Option<OpeningPrices>> {
    let fair_up = i128::from(fair_up_ppt);
    if !(1..10_000).contains(&tick_pips)
        || !(0..=SCALE).contains(&fair_up)
        || !(1..=BTC5_OPEN_PAIR_LIMIT_PIPS).contains(&pair_limit_pips)
    {
        return Err(Error::Range);
    }
    let allowance = add(mul(i128::from(tick_pips), PIP_PPT)?, FLOAT_TOLERANCE_PPT)?;
    let up_cap = add(fair_up, allowance)?;
    let down_cap = add(sub(SCALE, fair_up)?, allowance)?;
    let up_prices = maker_choices(up, tick_pips, now_ms, up_cap);
    let down_prices = maker_choices(down, tick_pips, now_ms, down_cap);
    let selected = up_prices
        .into_iter()
        .flatten()
        .flat_map(|up| {
            down_prices
                .into_iter()
                .flatten()
                .map(move |down| (up, down))
        })
        .filter(|(up, down)| up.saturating_add(*down) <= pair_limit_pips)
        .max_by_key(|&(up, down)| (up.saturating_add(down), Reverse(up.max(down)), up));
    Ok(selected.map(|(up_pips, down_pips)| OpeningPrices { up_pips, down_pips }))
}

fn maker_choices(book: Book, tick: u32, now_ms: u64, cap: i128) -> [Option<u32>; 2] {
    let usable = book.check().is_ok() && book.fresh(now_ms);
    let Some((bid, ask)) = book.bid_pips.zip(book.ask_pips).filter(|_| usable) else {
        return [None, None];
    };
    let Some(ticks) = bid.min(ask.saturating_sub(tick)).checked_div(tick) else {
        return [None, None];
    };
    let top = ticks.saturating_mul(tick);
    [top, top.saturating_sub(tick)].map(|price| {
        ((501..9500).contains(&price)
            && price < ask
            && bid.saturating_sub(price) < tick.saturating_mul(2)
            && i128::from(price).saturating_mul(PIP_PPT) <= cap)
            .then_some(price)
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_macros, reason = "Unit test assertions")]
mod tests {
    use super::*;

    fn bbo(bid_pips: u32, ask_pips: u32, depth_at_ms: u64) -> Book {
        Book {
            bid_pips: Some(bid_pips),
            ask_pips: Some(ask_pips),
            depth_at_ms: Some(depth_at_ms),
            ..Book::default()
        }
    }

    #[test]
    fn prefers_the_most_balanced_pair_and_uses_up_as_the_final_tie_breaker() {
        let book = bbo(5000, 5100, 1000);
        assert_eq!(
            btc5_opening_prices(book, book, 100, 3000, 500_000_000_000),
            Ok(Some(OpeningPrices {
                up_pips: 5000,
                down_pips: 4900,
            }))
        );
    }

    #[test]
    fn fixed_pair_cap_selects_a_cheaper_price_without_adding_worse_queue_levels() {
        let book = bbo(5000, 5100, 1000);
        assert_eq!(
            btc5_opening_prices_with_cost_cap(book, book, 100, 1000, 500_000_000_000, 9800),
            Ok(Some(OpeningPrices {
                up_pips: 4900,
                down_pips: 4900
            })),
        );
        assert_eq!(
            btc5_opening_prices_with_cost_cap(book, book, 100, 1000, 500_000_000_000, 9700),
            Ok(None),
        );
        assert_eq!(
            btc5_opening_prices_with_cost_cap(book, book, 100, 1000, 500_000_000_000, 10_000),
            Err(Error::Range),
        );
    }

    #[test]
    fn rejects_stale_or_future_bbo_and_caps_each_side_against_fair_value() {
        let book = bbo(5000, 5100, 1000);
        assert_eq!(
            btc5_opening_prices(book, book, 100, 3001, 500_000_000_000),
            Ok(None)
        );
        assert_eq!(
            btc5_opening_prices(book, book, 100, 999, 500_000_000_000),
            Ok(None)
        );
        assert_eq!(
            btc5_opening_prices(book, book, 100, 1000, 479_999_998_999),
            Ok(None)
        );
        assert_eq!(
            btc5_opening_prices(book, book, 100, 1000, 479_999_999_000),
            Ok(Some(OpeningPrices {
                up_pips: 4900,
                down_pips: 5000,
            }))
        );
    }

    #[test]
    fn filters_prices_on_extreme_boundaries_and_more_than_one_tick_back() {
        let down = bbo(9400, 9410, 1000);
        let up = bbo(500, 510, 1000);
        assert_eq!(
            btc5_opening_prices(up, down, 10, 1000, 55_000_000_000),
            Ok(None)
        );
        let up = bbo(4705, 4710, 1000);
        let down = bbo(5505, 5510, 1000);
        assert_eq!(
            btc5_opening_prices(up, down, 100, 1000, 460_000_000_000),
            Ok(None)
        );
    }
}
