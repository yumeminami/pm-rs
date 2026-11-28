//! Verify that a committed fill consumes its hold and release returns the remainder once.
//! Invalid spends preserve the balance. Recomputing holds from the opening size would credit twice.
//! See DESIGN.md §3 "Slice D: pm-oms, pm-risk and pm-ledger".
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pm_risk::{reserve, Hold, ReleaseError, ReleaseReason, RiskDecision};
use pm_types::{
    InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, TypesError, UnixSeconds,
};

fn intent(side: Side, price: &str, size: &str) -> Result<Intent, TypesError> {
    Intent::new(
        IntentId::new(7)?,
        InstrumentId::from_decimal_str("1")?,
        side,
        Price::from_decimal_str(price)?,
        Qty::from_decimal_str(size)?,
        OrderType::Fok,
        UnixSeconds::new(0),
    )
}

#[test]
fn validated_intent_and_exact_notional_required() {
    assert_eq!(intent(Side::Buy, "1", "5"), Err(TypesError::OutOfRange));
    assert_eq!(
        intent(Side::Buy, "0.39", "0.000001"),
        Err(TypesError::Precision)
    );
}

#[test]
fn spend_then_release_outstanding_hold_once() {
    for (price, opening, spent, reason) in [
        ("0.44", 2_200_000, 1_000_000, ReleaseReason::Canceled),
        ("0.39", 1_950_000, 1_950_000, ReleaseReason::Matched),
        ("0.39", 1_950_000, 0, ReleaseReason::OperatorCommand),
    ] {
        let intent = intent(Side::Buy, price, "5").unwrap();
        let decision = reserve(&intent);
        assert!(matches!(decision, RiskDecision::Reserved(_)));
        if let RiskDecision::Reserved(mut reservation) = decision {
            assert_eq!(reservation.intent(), intent.id());
            assert_eq!(reservation.held(), cash(opening));
            for (invalid, error) in [
                (0, TypesError::Zero),
                (-1, TypesError::OutOfRange),
                (opening + 1, TypesError::OutOfRange),
            ] {
                assert_eq!(reservation.apply(cash(invalid)), Err(error));
                assert_eq!(reservation.held(), cash(opening));
            }
            if spent > 0 {
                reservation.apply(cash(spent)).unwrap();
            }
            let remainder = cash(opening - spent);
            assert_eq!(reservation.held(), remainder);
            assert_eq!(reservation.release(reason), Ok(remainder));
        }
    }
}

fn cash(amount: i64) -> Hold {
    Hold::Cash(Micros::new(amount))
}

#[test]
fn off_grid_buy_is_rejected() {
    assert_eq!(
        intent(Side::Buy, "0.555", "10.999"),
        Err(TypesError::Precision)
    );
}

#[test]
fn matched_residual_preserves_reservation_for_return() {
    let order = intent(Side::Buy, "0.44", "5").unwrap();
    let RiskDecision::Reserved(mut r) = reserve(&order) else {
        panic!("expected reservation")
    };
    r.apply(cash(2_000_000)).unwrap();
    let ReleaseError::ResidualHold(r) = r.release(ReleaseReason::Matched).unwrap_err();
    assert_eq!(r.intent(), order.id());
    assert_eq!(r.release(ReleaseReason::Returned), Ok(cash(200_000)));
}

#[test]
fn sell_holds_and_returns_shares() {
    let order = intent(Side::Sell, "0.44", "5").unwrap();
    let RiskDecision::Reserved(mut r) = reserve(&order) else {
        panic!("expected reservation")
    };
    assert_eq!(r.held(), Hold::Shares(Some(order.signed_shares())));
    assert_eq!(r.apply(cash(1)), Err(TypesError::OutOfRange));
    r.apply(Hold::Shares(Some(Qty::new(2_000_000).unwrap())))
        .unwrap();
    assert_eq!(
        r.release(ReleaseReason::Canceled),
        Ok(Hold::Shares(Some(Qty::new(3_000_000).unwrap())))
    );
}

#[test]
fn booked_buy_fills_spend_the_same_collateral_from_the_reservation() {
    // First fill is at the limit. The second fills two shares at 0.39 or 0.44.
    for (second_collateral, residual, closing_cash) in
        [(780_000, 100_000, 900_000), (880_000, 0, 800_000)]
    {
        let order = intent(Side::Buy, "0.44", "5.00").unwrap();
        let RiskDecision::Reserved(mut reservation) = reserve(&order) else {
            panic!("expected buy reservation")
        };
        assert_eq!(reservation.held(), cash(2_200_000));
        let mut ledger = pm_ledger::Ledger::new(Micros::new(3_000_000)).unwrap();
        for (collateral, shares) in [(1_320_000, 3_000_000), (second_collateral, 2_000_000)] {
            let collateral = Micros::new(collateral);
            ledger
                .apply(order.side(), collateral, Qty::new(shares).unwrap())
                .unwrap();
            reservation.apply(Hold::Cash(collateral)).unwrap();
        }
        let released = reservation.release(ReleaseReason::Matched);
        if residual == 0 {
            assert_eq!(released, Ok(cash(0)));
        } else {
            let ReleaseError::ResidualHold(reservation) = released.unwrap_err();
            assert_eq!(reservation.held(), cash(residual));
            assert_eq!(
                reservation.release(ReleaseReason::Returned),
                Ok(cash(residual))
            );
        }
        assert_eq!(ledger.cash(), Micros::new(closing_cash));
        assert_eq!(ledger.inventory(), Some(order.signed_shares()));
    }
}

#[test]
fn fully_spent_sell_releases_no_shares_on_match() {
    let order = intent(Side::Sell, "0.44", "5").unwrap();
    let RiskDecision::Reserved(mut r) = reserve(&order) else {
        panic!("expected reservation")
    };
    r.apply(Hold::Shares(Some(order.signed_shares()))).unwrap();
    assert_eq!(r.held(), Hold::Shares(None));
    assert_eq!(r.release(ReleaseReason::Matched), Ok(Hold::Shares(None)));
}
