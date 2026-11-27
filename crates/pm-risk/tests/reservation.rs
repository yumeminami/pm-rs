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
    assert_eq!(r.held(), Hold::Shares(Some(order.size())));
    assert_eq!(r.apply(cash(1)), Err(TypesError::OutOfRange));
    r.apply(Hold::Shares(Some(Qty::new(2_000_000).unwrap())))
        .unwrap();
    assert_eq!(
        r.release(ReleaseReason::Canceled),
        Ok(Hold::Shares(Some(Qty::new(3_000_000).unwrap())))
    );
}

#[test]
fn fully_spent_sell_releases_no_shares_on_match() {
    let order = intent(Side::Sell, "0.44", "5").unwrap();
    let RiskDecision::Reserved(mut r) = reserve(&order) else {
        panic!("expected reservation")
    };
    r.apply(Hold::Shares(Some(order.size()))).unwrap();
    assert_eq!(r.held(), Hold::Shares(None));
    assert_eq!(r.release(ReleaseReason::Matched), Ok(Hold::Shares(None)));
}
