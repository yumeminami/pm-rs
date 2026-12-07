//! Reference-vector and failure-atomicity checks for the strategy-facing book.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
use pm_types::{BookError, BookUpdate, DepthBook, Price, Qty, Side, BOOK_SIDE_LIMIT};
fn level(p: u32, q: i64) -> (Price, Qty) {
    (Price::new(p), Qty::new(q).unwrap())
}
fn update(side: Side, p: u32, q: i64) -> BookUpdate {
    BookUpdate {
        side,
        price: Price::new(p),
        size_micros: q,
    }
}
#[test]
fn aggregate_updates_delete_and_replace_in_received_order() {
    let mut b = DepthBook::default();
    assert_eq!(b.changes(1, &[]), Err(BookError::SnapshotRequired));
    b.snapshot(
        10,
        &[level(4200, 9), level(4000, 3)],
        &[level(4800, 20), level(4600, 1)],
    )
    .unwrap();
    b.changes(
        10,
        &[
            update(Side::Buy, 4200, 0),
            update(Side::Buy, 4100, 7),
            update(Side::Buy, 4100, 8),
            update(Side::Sell, 4600, 0),
        ],
    )
    .unwrap();
    assert_eq!(
        b.bids().collect::<Vec<_>>(),
        vec![level(4000, 3), level(4100, 8)]
    );
    assert_eq!(b.best_ask(), Some(level(4800, 20)));
    b.snapshot(11, &[], &[]).unwrap();
    assert_eq!(b.timestamp_ms(), Some(11));
    assert_eq!(b.best_bid(), None);
}
#[test]
fn invalid_batches_and_snapshots_leave_the_previous_book_unchanged() {
    let mut b = DepthBook::default();
    b.snapshot(20, &[level(4200, 10)], &[level(4600, 20)])
        .unwrap();
    let before = b.clone();
    for updates in [
        vec![update(Side::Buy, 4100, 7), update(Side::Sell, 4500, -1)],
        vec![
            update(Side::Buy, 4200, 0),
            update(Side::Buy, 4200, 7),
            update(Side::Sell, 4600, 3),
            update(Side::Sell, 4100, 4),
        ],
        vec![update(Side::Buy, 4700, 1)],
        vec![update(Side::Buy, 0, 1)],
        vec![update(Side::Buy, 10000, 1)],
    ] {
        assert!(b.changes(21, &updates).is_err());
        assert_eq!(b, before);
    }
    assert_eq!(b.changes(19, &[]), Err(BookError::Timestamp));
    assert_eq!(
        b.snapshot(21, &[level(4100, 1), level(4100, 2)], &[]),
        Err(BookError::Duplicate)
    );
    assert_eq!(b, before);
    let levels: Vec<_> = (1..=BOOK_SIDE_LIMIT)
        .map(|p| level(u32::try_from(p).unwrap(), 1))
        .collect();
    b.snapshot(22, &levels, &[]).unwrap();
    let before = b.clone();
    assert_eq!(
        b.changes(23, &[update(Side::Buy, 1025, 1)]),
        Err(BookError::Capacity)
    );
    assert_eq!(b, before);
    b.changes(23, &[update(Side::Buy, 1025, 1), update(Side::Buy, 1, 0)])
        .unwrap();
    assert_eq!(b.bids().count(), BOOK_SIDE_LIMIT);
}
#[test]
fn deterministic_stream_matches_a_slow_level_vector_reference() {
    let mut book = DepthBook::default();
    book.snapshot(1, &[], &[]).unwrap();
    let mut reference: Vec<(Side, u32, i64)> = Vec::new();
    let mut seed = 291u64;
    for at in 2..2002 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let side = if seed.is_multiple_of(2) {
            Side::Buy
        } else {
            Side::Sell
        };
        let p = u32::try_from(seed % 80).unwrap() + if side == Side::Buy { 4000 } else { 5000 };
        let q = i64::try_from((seed / 100) % 5).unwrap();
        reference.retain(|(s, price, _)| *s != side || *price != p);
        if q > 0 {
            reference.push((side, p, q));
        }
        book.changes(at, &[update(side, p, q)]).unwrap();
        for (side, actual) in [
            (Side::Buy, book.bids().collect::<Vec<_>>()),
            (Side::Sell, book.asks().collect::<Vec<_>>()),
        ] {
            let mut expected: Vec<_> = reference
                .iter()
                .filter(|(s, _, _)| *s == side)
                .map(|(_, p, q)| level(*p, *q))
                .collect();
            expected.sort();
            assert_eq!(actual, expected);
        }
    }
}
