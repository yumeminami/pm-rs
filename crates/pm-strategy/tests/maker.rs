//! Exercise visible maker quotes with public events and exact expected volume.
//! Fail if a print without qualifying queue access produces a fill. Rejected:
//! using snapshots as evidence of execution.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::disallowed_methods)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
use pm_strategy::{
    account::RecordKind,
    book::{Book, Level},
    fill::queue_ahead,
    *,
};
use pm_types::Price;

const UP: TokenId = TokenId(1);
const DOWN: TokenId = TokenId(2);
fn new() -> Pack {
    let id = StrategyId("S019");
    let mut p = Pack::new(vec![(
        strategies::by_id(id.0).unwrap(),
        Account::new(id, 10_000_000_000, 1000, None).unwrap(),
    )])
    .unwrap();
    p.apply(Event::WindowOpen {
        at_ms: 0,
        window: Window {
            id: WindowId {
                asset: Asset::Btc,
                t0_s: 0,
            },
            len_s: 300,
            up: UP,
            down: DOWN,
            fee_rate_ppm: 50_000,
            tick_pips: 100,
            min_size_micros: 5_000_000,
            k_micros: None,
        },
    });
    p
}
fn level(price: u32, shares: i64) -> Level {
    Level {
        price: Price::new(price),
        size_micros: shares * 1_000_000,
    }
}
fn book(p: &mut Pack, token: TokenId, at_ms: u64, bid: u32, ask: u32, qty: i64) -> i64 {
    let book = Book::new(vec![level(bid, qty)], vec![level(ask, qty)]).unwrap();
    filled(&p.apply(Event::Book { at_ms, token, book }))
}
fn quote(p: &mut Pack, down_at: u64, up_at: u64) {
    assert_eq!(book(p, DOWN, down_at, 3600, 4000, 7), 0);
    assert_eq!(book(p, UP, up_at, 6000, 6100, 5), 0);
}
fn trade(
    p: &mut Pack,
    token: TokenId,
    at_ms: u64,
    side: TakerSide,
    price_pips: u32,
    shares: i64,
) -> Vec<(StrategyId, Record)> {
    p.apply(Event::Print(Print {
        token,
        at_ms,
        side,
        price_pips,
        size_micros: shares * 1_000_000,
        wallet_tag: None,
    }))
}
fn sell(p: &mut Pack, at: u64, price: u32, shares: i64) -> i64 {
    filled(&trade(p, UP, at, TakerSide::Sell, price, shares))
}
fn filled(out: &[(StrategyId, Record)]) -> i64 {
    out.iter()
        .filter_map(|(_, record)| match &record.kind {
            RecordKind::Fill { levels, .. } => levels.first().map(|f| {
                assert_eq!((f.price_pips, f.fee_micros), (6000, 0));
                f.shares_micros
            }),
            _ => None,
        })
        .sum()
}

#[test]
fn sell_print_alone_does_not_fill() {
    assert_eq!(sell(&mut new(), 11_000, 5800, 100), 0);
}

#[test]
fn irrelevant_prints_and_book_changes_leave_queue_unchanged() {
    let mut p = new();
    quote(&mut p, 10_000, 10_000);
    assert_eq!(sell(&mut p, 10_999, 5900, 100), 0);
    assert_eq!(sell(&mut p, 11_000, 6001, 100), 0);
    assert_eq!(
        filled(&trade(&mut p, DOWN, 11_001, TakerSide::Buy, 4000, 100)),
        0
    );
    assert_eq!(book(&mut p, UP, 11_002, 6000, 6100, 1), 0);
    assert_eq!(sell(&mut p, 11_003, 6000, 7), 0);
    assert_eq!(sell(&mut p, 11_004, 6000, 1), 1_000_000);
}

#[test]
fn at_price_fills_only_strict_excess_and_uses_each_print_once() {
    let mut p = new();
    quote(&mut p, 10_000, 10_000);
    assert_eq!(sell(&mut p, 11_000, 6000, 9), 2_000_000);
    assert_eq!(sell(&mut p, 11_001, 6000, 2), 2_000_000);
    assert_eq!(sell(&mut p, 11_002, 6000, 100), 12_666_666);
    assert_eq!(sell(&mut p, 11_003, 6000, 100), 0);
}

#[test]
fn through_price_ignores_queue_and_old_quote_fills_until_cancel_effective() {
    let mut p = new();
    quote(&mut p, 10_000, 10_000);
    book(&mut p, UP, 11_000, 5900, 6000, 50);
    assert_eq!(sell(&mut p, 11_999, 5800, 3), 3_000_000);
    assert_eq!(sell(&mut p, 12_000, 5950, 20), 0);
    assert_eq!(sell(&mut p, 12_001, 5950, 20), 0);
}

#[test]
fn quote_stop_and_hard_expiry_bound_matching() {
    let mut p = new();
    quote(&mut p, 269_000, 269_000);
    p.apply(Event::Tick { at_ms: 270_000 });
    assert_eq!(sell(&mut p, 270_999, 5900, 3), 3_000_000);
    assert_eq!(sell(&mut p, 271_000, 5900, 20), 0);
    let mut p = new();
    quote(&mut p, 269_000, 269_000);
    assert_eq!(sell(&mut p, 275_000, 5900, 20), 0);
}

#[test]
fn stale_complement_falls_back_to_own_depth() {
    let mut p = new();
    quote(&mut p, 2000, 10_000);
    let out = trade(&mut p, UP, 11_000, TakerSide::Sell, 6000, 6);
    assert!(out.iter().any(|(_, r)| matches!(
        r.kind,
        RecordKind::QuoteVisible {
            q_own_only: true,
            ahead_micros: 5_000_000,
            ..
        }
    )));
    assert_eq!(filled(&out), 1_000_000);
}

#[test]
fn queue_aggregates_equal_bids_and_improvement_starts_at_zero() {
    let own = Book::new(vec![level(6000, 5), level(6000, 6)], vec![level(6200, 5)]).unwrap();
    let complement = Book::new(vec![level(3900, 5)], vec![level(4000, 7)]).unwrap();
    assert_eq!(queue_ahead(&own, Some(&complement), 6000), Some(11_000_000));
    assert_eq!(queue_ahead(&own, Some(&complement), 6100), Some(0));
}

#[test]
fn feed_gap_cancels_visible_and_pending_quotes() {
    for gap_ms in [10_500, 11_500] {
        let mut p = new();
        quote(&mut p, 10_000, 10_000);
        if gap_ms > 11_000 {
            p.apply(Event::Tick { at_ms: 11_000 });
        }
        p.apply(Event::FeedGap {
            gap: Gap::Token(UP),
            at_ms: gap_ms,
        });
        assert_eq!(sell(&mut p, 12_000, 5900, 100), 0);
    }
}
