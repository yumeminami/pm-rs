//! Independent monetary and lifecycle expectations for the shared order owner.
//! Invalid evidence is atomic; terminality cannot erase missing execution debt.
//! See docs/SHARED_ORDER_LIFECYCLE.md.
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use pm_ledger::{Evidence, Execution, ExecutionKey, PortfolioBook, Settlement};
use pm_oms::{Order, OrderEvent as E, OrderState as S};
use pm_risk::{Discovery, Hold, OrderRisk};
use pm_types::{
    InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, TypesError, UnixSeconds,
};

fn intent() -> Intent {
    Intent::new(
        IntentId::new(1).unwrap(),
        InstrumentId::new([1; 32]).unwrap(),
        Side::Buy,
        Price::new(4400),
        Qty::new(5_000_000).unwrap(),
        OrderType::Gtd,
        UnixSeconds::new(1000),
    )
    .unwrap()
}
fn order() -> Order {
    Order::prepared(OrderRisk::new(intent(), Micros::new(100_000), Micros::new(0)).unwrap())
        .unwrap()
}
fn book() -> PortfolioBook {
    PortfolioBook::new(
        Micros::new(10_000_000),
        &[(intent().instrument(), Micros::new(0))],
        1,
        8,
    )
    .unwrap()
}
fn terms(cash: i64, shares: i64, fee: i64) -> Execution {
    Execution::new(
        Side::Buy,
        Micros::new(cash),
        Qty::new(shares).unwrap(),
        Micros::new(fee),
        Micros::new(0),
    )
    .unwrap()
}
fn hold(o: &Order) -> i64 {
    match o.risk().hold(Discovery::default()).unwrap() {
        Hold::Cash(n) => Some(n.micros()),
        _ => None,
    }
    .expect("cash reservation")
}
#[test]
fn historical_restore_requires_terminal_closed_state_and_keeps_debt() {
    let mut o = order();
    assert!(Order::from_terminal_checkpoint(S::Canceled, *o.risk()).is_err());
    o.observe_state(S::Canceled, 2_000_000, true).unwrap();
    let restored = Order::from_terminal_checkpoint(o.state(), *o.risk()).unwrap();
    assert_eq!(restored, o);
    assert_eq!(hold(&restored), 980_000);
    assert!(Order::from_terminal_checkpoint(S::Live, *o.risk()).is_err());
}

#[test]
fn cancel_reply_and_missing_execution_share_one_financial_lifecycle() {
    let mut o = order();
    assert_eq!((o.state(), hold(&o)), (S::Unknown, 2_300_000));
    o.transition(E::PlaceAccepted).unwrap();
    o.observe_state(S::PartiallyFilled, 2_000_000, true)
        .unwrap();
    o.transition(E::CancelCommitted).unwrap();
    o.observe_state(S::CancelUnknown, 2_000_000, false).unwrap();
    assert!(o.active());
    assert_eq!(hold(&o), 2_300_000);
    o.observe_state(S::Canceled, 2_000_000, true).unwrap();
    assert!(o.terminal() && o.risk().is_closed());
    assert_eq!(hold(&o), 980_000);
    let canceled = o;
    o.cancel_confirmed().unwrap();
    assert_eq!(o, canceled);

    let mut ledger = book();
    let execution = terms(800_000, 2_000_000, 20_000);
    let key = ExecutionKey::new(intent().id(), b"late-match").unwrap();
    let change = ledger
        .observe_change(
            intent().instrument(),
            key,
            execution,
            Settlement::Provisional,
            Evidence::Direct,
        )
        .unwrap();
    o.observe_execution(change).unwrap();
    assert_eq!((o.state(), hold(&o)), (S::Canceled, 0));
    assert_eq!(ledger.available_cash().unwrap().micros(), 9_180_000);
    assert_eq!(
        ledger
            .ledger(intent().instrument())
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        0
    );
    // Final credit comes from the ledger, not from the terminal order label.
    let change = ledger
        .observe_change(
            intent().instrument(),
            key,
            execution,
            Settlement::Final,
            Evidence::Direct,
        )
        .unwrap();
    o.observe_execution(change).unwrap();
    assert_eq!(
        ledger
            .ledger(intent().instrument())
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        2_000_000
    );
}

#[test]
fn canonical_reversal_updates_state_and_risk_together_once() {
    let mut o = order();
    let mut ledger = book();
    let key = ExecutionKey::new(intent().id(), b"reversed").unwrap();
    let execution = terms(2_100_000, 5_000_000, 30_000);
    let fill = ledger
        .observe_change(
            intent().instrument(),
            key,
            execution,
            Settlement::Provisional,
            Evidence::Direct,
        )
        .unwrap();
    o.observe_execution(fill).unwrap();
    o.observe_state(S::Matched, 5_000_000, true).unwrap();
    assert_eq!(hold(&o), 0);
    let before = o;
    assert_eq!(
        o.transition(E::ExecutionReversed),
        Err(TypesError::InvalidTransition)
    );
    assert_eq!(o, before);
    let reverse = ledger
        .observe_change(
            intent().instrument(),
            key,
            execution,
            Settlement::Reversed,
            Evidence::Direct,
        )
        .unwrap();
    o.observe_execution(reverse).unwrap();
    assert_eq!(o.state(), S::Canceled);
    assert!(o.risk().needs_reconcile());
    assert_eq!((o.risk().totals().net, hold(&o)), (0, 2_270_000));
    let before = o;
    assert_eq!(
        o.observe_execution(reverse),
        Err(TypesError::InvalidTransition)
    );
    assert_eq!(o, before);
    o.cancel_confirmed().unwrap();
    assert_eq!(hold(&o), 0);
    let repeat = ledger
        .observe_change(
            intent().instrument(),
            key,
            execution,
            Settlement::Reversed,
            Evidence::Direct,
        )
        .unwrap();
    o.observe_execution(repeat).unwrap();
    assert_eq!(o.risk().totals().reversed, 1);
    assert!(!o.risk().needs_reconcile());
    assert_eq!((o.state(), hold(&o)), (S::Canceled, 0));
}

#[test]
fn invalid_observations_cannot_partly_advance_progress_or_close_risk() {
    let mut o = order();
    let before = o;
    assert_eq!(
        o.observe_state(S::Released, 2_000_000, true),
        Err(TypesError::InvalidTransition)
    );
    assert_eq!(o, before);
    assert_eq!(
        o.observe_state(S::Matched, 5_000_001, true),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(o, before);
    o.observe_state(S::Canceled, 2_000_000, false).unwrap();
    let before = o;
    assert_eq!(
        o.observe_state(S::PartiallyFilled, 3_000_000, true),
        Err(TypesError::InvalidTransition)
    );
    assert_eq!(o, before);
    assert_eq!(
        o.observe_state(S::Canceled, 1_000_000, true),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(o, before);
    assert_eq!(hold(&o), 980_000);
}

#[test]
fn every_reachable_order_state_has_the_same_financial_terminality() {
    let q = Qty::new(1_000_000).unwrap();
    let paths = [
        (vec![], S::Unknown, false),
        (vec![E::BoundExhausted], S::UnknownHeld, false),
        (vec![E::PlaceAccepted], S::Ack, false),
        (vec![E::Adopted], S::Live, false),
        (vec![E::Partial(q)], S::PartiallyFilled, false),
        (
            vec![E::Full(Qty::new(5_000_000).unwrap())],
            S::Matched,
            true,
        ),
        (vec![E::Canceled(None)], S::Canceled, true),
        (
            vec![E::PlaceAccepted, E::CancelCommitted],
            S::CancelInFlight,
            false,
        ),
        (
            vec![E::PlaceAccepted, E::CancelCommitted, E::CancelReplyLost],
            S::CancelUnknown,
            false,
        ),
        (
            vec![E::BoundExhausted, E::OperatorReleased],
            S::Released,
            true,
        ),
        (vec![E::PlaceRejected], S::Rejected, true),
    ];
    for (events, state, terminal) in paths {
        let mut o = order();
        for event in events {
            o.transition(event).unwrap();
        }
        assert_eq!(
            (o.state(), o.terminal(), o.risk().is_closed()),
            (state, terminal, terminal)
        );
    }
}

#[test]
fn preparation_cannot_reset_progress_and_rejection_cannot_follow_acceptance() {
    let mut risk = OrderRisk::new(intent(), Micros::new(0), Micros::new(0)).unwrap();
    risk.observe_matched(1).unwrap();
    assert_eq!(Order::prepared(risk), Err(TypesError::InvalidTransition));
    let mut o = order();
    o.observe_state(S::Rejected, 0, true).unwrap();
    assert_eq!((o.state(), hold(&o)), (S::Rejected, 0));
    assert!(o.terminal());
    let mut accepted = order();
    accepted.transition(E::PlaceAccepted).unwrap();
    let before = accepted;
    assert_eq!(
        accepted.observe_state(S::Rejected, 0, true),
        Err(TypesError::InvalidTransition)
    );
    assert_eq!(accepted, before);
    // Preserve the existing authenticated evidence table: adoption after Ack
    // is inconclusive, not a second independent paper transition rule.
    accepted.observe_state(S::Live, 0, false).unwrap();
    assert_eq!(accepted, before);
}
