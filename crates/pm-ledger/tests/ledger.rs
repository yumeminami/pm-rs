//! Exercise the two balances together so failed fills cannot partly book.
//! Flat inventory is absent. Reject checking cash alone because inventory can overflow.
//! See DESIGN.md §3 "Slice D: pm-oms, pm-risk and pm-ledger".
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use pm_ledger::Ledger;
use pm_types::{Micros, Price, Qty, Side, TypesError};

#[test]
fn buy_then_sell_restores_opening_balances() {
    let price = Price::from_decimal_str("0.39").unwrap();
    let qty = Qty::from_decimal_str("5").unwrap();
    let opening = Ledger::new(Micros::new(2_000_000));
    let mut ledger = opening;
    assert_eq!(ledger.inventory(), None);
    assert_eq!(
        ledger.apply(Side::Sell, price, qty),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(ledger, opening);
    ledger.apply(Side::Buy, price, qty).unwrap();
    assert_eq!(ledger.inventory(), Some(Qty::new(5_000_000).unwrap()));
    assert_eq!(ledger.cash(), Micros::new(50_000));
    let before = ledger;
    assert_eq!(
        ledger.apply(Side::Buy, price, qty),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(ledger, before);
    ledger.apply(Side::Sell, price, qty).unwrap();
    assert_eq!(ledger, opening);
}

#[test]
fn overflow_preserves_both_balances() {
    let low = Price::from_decimal_str("0.1").unwrap();
    let high = Price::from_decimal_str("0.9").unwrap();
    let mut ledger = Ledger::new(Micros::new(i64::MAX));
    let qty = Qty::new(i64::MAX - 7).unwrap();
    ledger.apply(Side::Buy, low, qty).unwrap();
    let before = ledger;
    for (side, price, size) in [
        (Side::Buy, low, Qty::new(10).unwrap()),
        (Side::Sell, high, qty),
    ] {
        assert_eq!(ledger.apply(side, price, size), Err(TypesError::Overflow));
        assert_eq!(ledger, before);
    }
}
