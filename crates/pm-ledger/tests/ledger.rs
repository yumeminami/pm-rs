//! Exercise the two balances together so failed fills cannot partly book.
//! Flat inventory is absent. Reject checking cash alone because inventory can overflow.
//! See DESIGN.md §3 "Slice D: pm-oms, pm-risk and pm-ledger".
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use pm_ledger::Ledger;
use pm_types::{Micros, Qty, Side, TypesError};

#[test]
fn buy_then_sell_restores_opening_balances() {
    let collateral = Micros::new(1_950_000);
    let qty = Qty::from_decimal_str("5").unwrap();
    let opening = Ledger::new(Micros::new(2_000_000)).unwrap();
    let mut ledger = opening;
    assert_eq!(ledger.inventory(), None);
    assert_eq!(
        ledger.apply(Side::Buy, Micros::new(0), qty),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(ledger, opening);
    assert_eq!(
        ledger.apply(Side::Sell, collateral, qty),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(ledger, opening);
    ledger.apply(Side::Buy, collateral, qty).unwrap();
    assert_eq!(ledger.inventory(), Some(Qty::new(5_000_000).unwrap()));
    assert_eq!(ledger.cash(), Micros::new(50_000));
    let before = ledger;
    assert_eq!(
        ledger.apply(Side::Buy, collateral, qty),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(ledger, before);
    ledger.apply(Side::Sell, collateral, qty).unwrap();
    assert_eq!(ledger, opening);
}

#[test]
fn overflow_preserves_both_balances() {
    let low = Micros::new(1);
    let high = Micros::new(2);
    let mut ledger = Ledger::new(Micros::new(i64::MAX)).unwrap();
    let qty = Qty::new(i64::MAX - 7).unwrap();
    ledger.apply(Side::Buy, low, qty).unwrap();
    let before = ledger;
    for (side, collateral, size) in [
        (Side::Buy, low, Qty::new(10).unwrap()),
        (Side::Sell, high, qty),
    ] {
        assert_eq!(
            ledger.apply(side, collateral, size),
            Err(TypesError::Overflow)
        );
        assert_eq!(ledger, before);
    }
}

// docs/evidence/m0/protocol_samples.md: makerAmount/takerAmount use integer 1e-6 token units.
// get_market_order_amounts BUY $1 at 0.123 on tick 0.001 yields 8.13008 shares.
#[test]
fn five_decimal_fill_at_exact_cash_boundary() {
    let collateral = Micros::new(1_000_000);
    let shares = Qty::new(8_130_080).unwrap();
    let mut ledger = Ledger::new(collateral).unwrap();
    ledger.apply(Side::Buy, collateral, shares).unwrap();
    assert_eq!(ledger.cash(), Micros::new(0));
    assert_eq!(ledger.inventory(), Some(shares));
    let mut short = Ledger::new(Micros::new(999_999)).unwrap();
    let before = short;
    assert_eq!(
        short.apply(Side::Buy, collateral, shares),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(short, before);
    assert_eq!(Ledger::new(Micros::new(-1)), Err(TypesError::OutOfRange));
}
