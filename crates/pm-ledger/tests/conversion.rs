//! Exact terminal inventory conversion uses the same cash owner and retry rules.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{Evidence, Execution, ExecutionKey, PortfolioBook, Settlement};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side};
fn id(n: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(n).unwrap()
}
fn key(n: u64) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(n).unwrap(), b"fill").unwrap()
}
fn terms() -> Execution {
    Execution::new(
        Side::Buy,
        Micros::new(2),
        Qty::new(3).unwrap(),
        Micros::new(1),
        Micros::new(0),
    )
    .unwrap()
}
fn book() -> PortfolioBook {
    let mut b = PortfolioBook::new(
        Micros::new(100),
        &[(id("1"), Micros::new(0)), (id("2"), Micros::new(7))],
        2,
        8,
    )
    .unwrap();
    b.observe(
        id("1"),
        key(1),
        terms(),
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    b
}
#[test]
fn exact_cash_need_not_have_a_representable_rate() {
    let mut b = book();
    b.convert_inventory(
        &[(id("1"), Micros::new(3)), (id("2"), Micros::new(7))],
        Micros::new(3),
    )
    .unwrap();
    assert_eq!(b.cash().unwrap().micros(), 100);
    assert_eq!(b.cash_fees().micros(), 1);
    assert_eq!(b.ledger(id("1")).unwrap().settled_shares().micros(), 0);
    assert_eq!(b.ledger(id("2")).unwrap().settled_shares().micros(), 0);
    assert!(b.closed(id("1")) && b.closed(id("2")));
    b.observe(
        id("1"),
        key(1),
        terms(),
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(b.cash().unwrap().micros(), 100);
    assert!(b
        .observe(
            id("1"),
            key(2),
            terms(),
            Settlement::Final,
            Evidence::Direct
        )
        .is_err());
    assert!(b
        .convert_inventory(&[(id("1"), Micros::new(3))], Micros::new(1))
        .is_err());
    assert!(b.redeem(id("1"), Micros::new(0)).is_err());
}
#[test]
fn every_rejected_batch_is_atomic() {
    for (rows, cash) in [
        (
            vec![(id("1"), Micros::new(3)), (id("2"), Micros::new(6))],
            3,
        ),
        (
            vec![(id("1"), Micros::new(3)), (id("1"), Micros::new(3))],
            3,
        ),
        (
            vec![(id("1"), Micros::new(3)), (id("9"), Micros::new(3))],
            3,
        ),
        (vec![(id("1"), Micros::new(3))], -1),
        (vec![(id("1"), Micros::new(3))], 4),
        (vec![], 0),
    ] {
        let mut b = book();
        assert!(b.convert_inventory(&rows, Micros::new(cash)).is_err());
        assert_eq!(b.cash().unwrap().micros(), 97);
        assert_eq!(b.ledger(id("1")).unwrap().settled_shares().micros(), 3);
        assert_eq!(b.ledger(id("2")).unwrap().settled_shares().micros(), 7);
        assert!(!b.closed(id("1")) && !b.closed(id("2")));
    }
}
#[test]
fn pending_inventory_and_cash_overflow_hold_the_entire_conversion() {
    let mut b = book();
    b.observe(
        id("2"),
        key(2),
        terms(),
        Settlement::Provisional,
        Evidence::Direct,
    )
    .unwrap();
    assert!(b
        .convert_inventory(
            &[(id("1"), Micros::new(3)), (id("2"), Micros::new(7))],
            Micros::new(1)
        )
        .is_err());
    assert_eq!(b.ledger(id("1")).unwrap().settled_shares().micros(), 3);
    let mut b =
        PortfolioBook::new(Micros::new(i64::MAX), &[(id("1"), Micros::new(1))], 1, 1).unwrap();
    assert!(b
        .convert_inventory(&[(id("1"), Micros::new(1))], Micros::new(1))
        .is_err());
    assert!(!b.closed(id("1")));
    assert_eq!(b.cash().unwrap().micros(), i64::MAX);
    b.convert_inventory(&[(id("1"), Micros::new(1))], Micros::new(0))
        .unwrap();
    assert_eq!(b.ledger(id("1")).unwrap().settled_shares().micros(), 0);
}
