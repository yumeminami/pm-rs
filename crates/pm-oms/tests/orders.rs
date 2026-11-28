//! Check the committed evidence table and signing amounts so replay agrees with the signer.
//! Unlisted transitions fail, ambiguous evidence preserves holds, and amounts stay exact.
//! Reject sampled transitions and copied vectors. See DESIGN.md §3 "Slice D: pm-oms, pm-risk and pm-ledger".
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use pm_oms::{apply, maker_taker_amounts, OrderEvent as E, OrderState as S};
use pm_types::{Micros, Price, Qty, Side, TypesError};

// Each row pins the exact result for every event.
#[test]
fn committed_evidence_matrix_including_inconclusive_404() {
    use S::*;
    let q = Qty::new(1).unwrap();
    let events = [
        E::PreparedCommitted,
        E::PlaceAccepted,
        E::Adopted,
        E::Partial(q),
        E::Full(q),
        E::Canceled(None),
        E::Canceled(Some(q)),
        E::Inconclusive,
        E::BoundExhausted,
        E::CancelCommitted,
        E::CancelReplyLost,
        E::OperatorReleased,
    ];
    let err = Err(TypesError::InvalidTransition);
    let [u, h, a, l, p, m, c, i, x, r] = [
        Unknown,
        UnknownHeld,
        Ack,
        Live,
        PartiallyFilled,
        Matched,
        Canceled,
        CancelInFlight,
        CancelUnknown,
        Released,
    ]
    .map(|state| Ok(Some(state)));
    // Columns follow the events above, including both canceled quantity shapes.
    let resting = |state| [err, err, state, p, m, c, c, state, err, i, err, err];
    let terminal = |state| {
        [
            err, err, state, err, err, err, err, state, err, err, err, err,
        ]
    };
    let rows = [
        (
            None,
            [
                u,
                err,
                Err(TypesError::UnknownOrder),
                err,
                err,
                err,
                err,
                Ok(None),
                err,
                err,
                err,
                err,
            ],
        ),
        (Some(Unknown), [err, a, l, p, m, c, c, u, h, err, err, err]),
        (
            Some(UnknownHeld),
            [err, err, l, p, m, c, c, h, err, err, err, r],
        ),
        (Some(Ack), resting(a)),
        (Some(Live), resting(l)),
        (Some(PartiallyFilled), resting(p)),
        (Some(Matched), terminal(m)),
        (Some(Canceled), terminal(c)),
        (Some(Rejected), terminal(Ok(Some(Rejected)))),
        (
            Some(CancelInFlight),
            [err, err, i, i, m, c, c, i, err, err, x, err],
        ),
        (
            Some(CancelUnknown),
            [err, err, l, x, m, c, c, x, err, i, err, err],
        ),
        (Some(Released), [err, r, r, r, r, r, r, r, r, r, r, r]),
    ];
    for (state, row) in rows {
        assert_eq!(events.len(), row.len());
        for (event, expected) in events.into_iter().zip(row) {
            assert_eq!(apply(state, event), expected, "{state:?} + {event:?}");
        }
    }
}

#[test]
fn rejection_requires_an_unaccepted_order() {
    use S::*;
    for state in [
        None,
        Some(Unknown),
        Some(UnknownHeld),
        Some(Ack),
        Some(Live),
        Some(PartiallyFilled),
        Some(Matched),
        Some(Canceled),
        Some(CancelInFlight),
        Some(CancelUnknown),
        Some(Released),
        Some(Rejected),
    ] {
        let expected = match state {
            Some(Unknown) => Ok(Some(Rejected)),
            Some(Released) => Ok(Some(Released)),
            _ => Err(TypesError::InvalidTransition),
        };
        assert_eq!(apply(state, E::PlaceRejected), expected, "{state:?}");
    }
}

// Read only named scalars from the fixture's pretty-printed object at its own indentation.
fn scalar<'a>(object: &'a str, indent: &str, key: &str) -> &'a str {
    let prefix = format!("{indent}\"{key}\": ");
    object
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .expect("missing public field")
        .trim_end_matches(',')
        .trim_matches('"')
}

#[test]
fn v2_order_amounts_match_public_fixture_fields() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/evidence/m0/signing_hmac_vectors.json");
    let fixture = std::fs::read_to_string(path).unwrap();
    let fixed = fixture
        .split_once("  \"fixed_inputs\": {\n")
        .unwrap()
        .1
        .split_once("\n  }")
        .unwrap()
        .0;
    let price = Price::from_decimal_str(scalar(fixed, "    ", "price")).unwrap();
    let qty = Qty::from_decimal_str(scalar(fixed, "    ", "size")).unwrap();
    let orders = fixture
        .split_once("  \"orders\": [\n")
        .unwrap()
        .1
        .split_once("\n  ]")
        .unwrap()
        .0;
    let mut checked_buy = false;
    let mut checked_sell = false;
    let mut skipped = 0;
    for order in orders
        .strip_prefix("    {\n")
        .unwrap()
        .split("\n    },\n    {\n")
    {
        let version = scalar(order, "      ", "version");
        if version == "1" {
            skipped += 1;
            continue;
        }
        assert!(matches!(version, "2" | "v2"));
        let side = if scalar(order, "      ", "side") == "BUY" {
            checked_buy = true;
            Side::Buy
        } else {
            assert_eq!(scalar(order, "      ", "side"), "SELL");
            checked_sell = true;
            Side::Sell
        };
        let fields = order
            .split_once("      \"fields\": {\n")
            .unwrap()
            .1
            .split_once("\n      }")
            .unwrap()
            .0;
        let amount = |key| Micros::new(scalar(fields, "        ", key).parse().unwrap());
        assert_eq!(
            maker_taker_amounts(side, price, qty),
            Ok((amount("makerAmount"), amount("takerAmount")))
        );
    }
    assert!(checked_buy && checked_sell);
    assert_eq!(skipped, 4);
}

#[test]
fn raw_zero_price_cannot_supply_signing_amounts() {
    assert_eq!(
        maker_taker_amounts(Side::Buy, Price::new(0), Qty::new(1).unwrap()),
        Err(TypesError::OutOfRange)
    );
}

#[test]
fn replay_journaled_reconcile_answers_never_err() {
    use S::*;
    assert_eq!(apply(None, E::Adopted), Err(TypesError::UnknownOrder));
    assert_eq!(apply(None, E::Inconclusive), Ok(None));
    for state in [
        Some(Unknown),
        Some(UnknownHeld),
        Some(Ack),
        Some(Live),
        Some(PartiallyFilled),
        Some(Matched),
        Some(Canceled),
        Some(CancelInFlight),
        Some(CancelUnknown),
        Some(Released),
    ] {
        for event in [E::Adopted, E::Inconclusive] {
            assert!(apply(state, event).is_ok(), "{state:?} + {event:?}");
        }
    }
}

#[test]
fn signing_rejects_off_grid_size() {
    assert_eq!(
        maker_taker_amounts(Side::Buy, Price::new(5550), Qty::new(10_999_000).unwrap()),
        Err(TypesError::Precision)
    );
}

#[test]
fn reversed_execution_never_reopens_an_order() {
    assert_eq!(
        apply(None, E::ExecutionReversed),
        Err(TypesError::InvalidTransition)
    );
    for state in [
        S::Unknown,
        S::UnknownHeld,
        S::Ack,
        S::Live,
        S::PartiallyFilled,
        S::Matched,
        S::Canceled,
        S::CancelInFlight,
        S::CancelUnknown,
        S::Released,
    ] {
        assert_eq!(
            apply(Some(state), E::ExecutionReversed),
            Ok(Some(if state == S::Matched {
                S::Canceled
            } else {
                state
            }))
        );
    }
}
