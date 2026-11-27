//! Verify that a committed fill consumes its hold and release returns the remainder once.
//! Invalid spends preserve the balance. Recomputing holds from the opening size would credit twice.
//! See DESIGN.md §3 "Slice D: pm-oms, pm-risk and pm-ledger".
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use pm_risk::{reserve, ReleaseReason, RiskDecision};
use pm_types::{
    InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, TypesError, UnixSeconds,
};

fn intent(price: &str, size: &str) -> Result<Intent, TypesError> {
    Intent::new(
        IntentId::new(7)?,
        InstrumentId::from_decimal_str("1")?,
        Side::Buy,
        Price::from_decimal_str(price)?,
        Qty::from_decimal_str(size)?,
        OrderType::Fok,
        UnixSeconds::new(0),
    )
}

#[test]
fn validated_intent_and_exact_notional_required() {
    assert_eq!(intent("1", "5"), Err(TypesError::OutOfRange));
    assert_eq!(
        reserve(&intent("0.39", "0.000001").unwrap()),
        RiskDecision::Rejected(TypesError::Precision)
    );
}

#[test]
fn spend_then_release_outstanding_hold_once() {
    for (price, opening, spent, reason) in [
        ("0.44", 2_200_000, 1_000_000, ReleaseReason::Canceled),
        ("0.39", 1_950_000, 1_950_000, ReleaseReason::Matched),
        ("0.39", 1_950_000, 0, ReleaseReason::OperatorCommand),
    ] {
        let intent = intent(price, "5").unwrap();
        let decision = reserve(&intent);
        assert!(matches!(decision, RiskDecision::Reserved(_)));
        if let RiskDecision::Reserved(mut reservation) = decision {
            assert_eq!(reservation.intent(), intent.id());
            assert_eq!(reservation.held(), Micros::new(opening));
            for (invalid, error) in [
                (0, TypesError::Zero),
                (-1, TypesError::OutOfRange),
                (opening + 1, TypesError::OutOfRange),
            ] {
                assert_eq!(reservation.apply(Micros::new(invalid)), Err(error));
                assert_eq!(reservation.held(), Micros::new(opening));
            }
            if spent > 0 {
                reservation.apply(Micros::new(spent)).unwrap();
            }
            let remainder = Micros::new(opening - spent);
            assert_eq!(reservation.held(), remainder);
            assert_eq!(reservation.release(reason), Ok(remainder));
            assert_eq!(reservation.held(), Micros::new(0));
            assert_eq!(reservation.release(reason), Ok(Micros::new(0)));
        }
    }
}
