//! Independent amount and failure oracles for the shared account transaction.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use pm_types::{Intent, IntentId, OrderType, Price, Side, UnixSeconds};

#[derive(Clone, Default)]
struct Data {
    discovery: Discovery,
    legacy: Option<Hold>,
}
impl Context for Data {
    fn discovery(&self) -> Discovery {
        self.discovery
    }
    fn legacy_hold(&self) -> Option<Hold> {
        self.legacy
    }
}
fn token(n: u8) -> InstrumentId {
    InstrumentId::new([n; 32]).unwrap()
}
fn account(cash: i64, shares: i64, limit: usize) -> ExecutionAccount<Data> {
    ExecutionAccount::new(
        Micros::new(cash),
        &[
            (token(1), Micros::new(shares)),
            (token(2), Micros::new(20_000_000)),
        ],
        2,
        16,
        Some(limit),
    )
    .unwrap()
}
fn intent(id: u64, instrument: u8, side: Side) -> Intent {
    Intent::new(
        IntentId::new(id).unwrap(),
        token(instrument),
        side,
        Price::new(4000),
        Qty::new(5_000_000).unwrap(),
        OrderType::Gtd,
        UnixSeconds::new(2000),
    )
    .unwrap()
}
fn order(id: u64, instrument: u8, side: Side) -> Record<Data> {
    Record::new(
        OrderRisk::new(intent(id, instrument, side), Micros::new(0), Micros::new(0)).unwrap(),
        Data::default(),
    )
    .unwrap()
}
fn fact(id: u64, state: Settlement) -> ExecutionFact {
    ExecutionFact {
        instrument: token(1),
        key: ExecutionKey::new(IntentId::new(id).unwrap(), b"fill").unwrap(),
        execution: terms(2_000_000, 5_000_000),
        state,
        evidence: Evidence::Direct,
    }
}
fn terms(cash: i64, shares: i64) -> Execution {
    Execution::new(
        Side::Buy,
        Micros::new(cash),
        Qty::new(shares).unwrap(),
        Micros::new(0),
        Micros::new(0),
    )
    .unwrap()
}
#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    ledgers: Vec<pm_ledger::SettlementLedger>,
    orders: Vec<(u64, Order)>,
    trades: Vec<(ExecutionKey, pm_ledger::PortfolioTrade)>,
}
fn snapshot(account: &ExecutionAccount<Data>) -> Snapshot {
    Snapshot {
        ledgers: [token(1), token(2)]
            .into_iter()
            .map(|i| account.book().ledger(i).unwrap())
            .collect(),
        orders: account
            .orders()
            .iter()
            .map(|(&id, o)| (id, *o.core()))
            .collect(),
        trades: account.book().trades().map(|(k, t)| (*k, *t)).collect(),
    }
}
#[test]
fn historical_late_debt_uses_shared_funds_without_consuming_resident_capacity() {
    let mut a = account(10_000_000, 0, 1);
    a.insert(order(1, 1, Side::Buy)).unwrap();
    a.order_mut(&1).unwrap().cancel_confirmed().unwrap();
    let cold = a.archive_terminal(1).unwrap();
    assert_eq!(a.historical_orders(), 1);
    a.insert(order(2, 2, Side::Buy)).unwrap();
    assert_eq!(a.available(token(1)).unwrap().0, 8_000_000);
    a.attach_historical(cold).unwrap();
    assert!(a.insert(order(3, 1, Side::Buy)).is_err());
    #[cfg(feature = "auto-strategy")]
    assert!(a.snapshot_with(|d| Ok(d.clone())).is_err());
    a.order_mut(&1).unwrap().discovery.quantity = 5_000_000;
    let cold = a.detach_historical(1).unwrap();
    assert_eq!(a.orders().len(), 1);
    assert_eq!(a.available(token(2)).unwrap().0, 6_000_000);
    assert!(a.historical_pending());
    a.attach_historical(cold).unwrap();
    a.observe(fact(1, Settlement::Final)).unwrap();
    let cold = a.detach_historical(1).unwrap();
    assert!(!a.historical_pending());
    assert_eq!(a.available(token(2)).unwrap().0, 6_000_000);
    assert_eq!(a.book().cash().unwrap().micros(), 8_000_000);
    a.attach_historical(cold).unwrap();
    a.observe(fact(1, Settlement::Final)).unwrap();
    a.detach_historical(1).unwrap();
    assert_eq!(a.book().cash().unwrap().micros(), 8_000_000);
    assert!(a.observe(fact(1, Settlement::Final)).is_err());
    assert!(a.insert(order(1, 1, Side::Buy)).is_err());
}

#[test]
fn rejection_or_changed_execution_cannot_publish_either_half() {
    let mut a = account(10_000_000, 0, 8);
    a.insert(order(1, 1, Side::Buy)).unwrap();
    let fill = fact(1, Settlement::Provisional);
    let before = snapshot(&a);
    assert!(a
        .execute(fill, |_| Err(crate::Error::Invalid("policy refusal")))
        .is_err());
    assert_eq!(snapshot(&a), before);
    assert!(a
        .observe(ExecutionFact {
            instrument: token(2),
            ..fill
        })
        .is_err());
    assert_eq!(snapshot(&a), before);
    a.observe(fill).unwrap();
    let booked = snapshot(&a);
    assert!(a
        .observe(ExecutionFact {
            execution: terms(2_000_001, 5_000_000),
            ..fill
        })
        .is_err());
    assert_eq!(snapshot(&a), booked);
    assert_eq!(a.book().available_cash().unwrap().micros(), 8_000_000);
    assert_eq!(a.orders()[&1].core().risk().totals().gross, 5_000_000);
}

#[test]
fn overflow_in_ledger_or_order_counters_is_atomic() {
    let mut a = account(10_000_000, i64::MAX, 8);
    a.insert(order(1, 1, Side::Buy)).unwrap();
    let before = snapshot(&a);
    assert!(a.observe(fact(1, Settlement::Final)).is_err());
    assert_eq!(snapshot(&a), before);

    // Reversal refunds inventory, but historical gross quantity remains evidence.
    // The second fill fits the ledger and overflows only that order's counter.
    let mut a = account(10_000_000, 0, 8);
    a.insert(order(1, 1, Side::Buy)).unwrap();
    let huge = ExecutionFact {
        execution: terms(1, i64::MAX - 100),
        ..fact(1, Settlement::Provisional)
    };
    a.observe(huge).unwrap();
    a.observe(ExecutionFact {
        state: Settlement::Reversed,
        ..huge
    })
    .unwrap();
    let before = snapshot(&a);
    let second = ExecutionFact {
        key: ExecutionKey::new(IntentId::new(1).unwrap(), b"second").unwrap(),
        execution: terms(1, 200),
        ..huge
    };
    assert!(a.observe(second).is_err());
    assert_eq!(snapshot(&a), before);
}

#[test]
fn duplicate_finality_and_reversal_keep_order_and_money_coupled() {
    let mut a = account(10_000_000, 0, 8);
    a.insert(order(1, 1, Side::Buy)).unwrap();
    let fill = fact(1, Settlement::Provisional);
    a.observe(fill).unwrap();
    a.order_mut(&1)
        .unwrap()
        .observe_state(OrderState::Matched, 5_000_000, true)
        .unwrap();
    assert_eq!(a.available(token(1)).unwrap(), (8_000_000, 0));
    a.observe(fill).unwrap();
    assert_eq!(a.orders()[&1].core().risk().totals().gross, 5_000_000);
    let provisional = a.clone();
    a.observe(ExecutionFact {
        state: Settlement::Final,
        ..fill
    })
    .unwrap();
    assert_eq!(a.available(token(1)).unwrap(), (8_000_000, 5_000_000));
    let finalized = snapshot(&a);
    assert!(a
        .observe(ExecutionFact {
            state: Settlement::Reversed,
            ..fill
        })
        .is_err());
    assert_eq!(snapshot(&a), finalized);
    // Direct finality is immutable. Reverse the provisional branch instead.
    a = provisional;
    a.observe(ExecutionFact {
        state: Settlement::Reversed,
        ..fill
    })
    .unwrap();
    let o = &a.orders()[&1];
    assert_eq!(o.state(), OrderState::Canceled);
    assert!(o.core().risk().needs_reconcile());
    assert_eq!(o.core().risk().totals().net, 0);
    assert_eq!(o.core().risk().totals().reversed, 1);
    assert_eq!(a.available(token(1)).unwrap(), (8_000_000, 0));
    assert!(a.retire(1, &[1]).is_err());
    a.observe(ExecutionFact {
        state: Settlement::Reversed,
        ..fill
    })
    .unwrap();
    assert_eq!(a.orders()[&1].core().risk().totals().reversed, 1);
    assert_eq!(a.book().settled_cash().micros(), 10_000_000);
}

#[test]
fn commit_reprojects_after_an_intervening_execution() {
    let mut a = account(10_000_000, 0, 8);
    for id in 1..=2 {
        a.insert(order(id, 1, Side::Buy)).unwrap();
    }
    let fill = fact(1, Settlement::Final);
    let stale = a.projected(fill).unwrap();
    a.observe(fact(2, Settlement::Final)).unwrap();
    a.execute(fill, |current| {
        assert!(current.change().revision() > stale.change().revision());
        assert_eq!(current.change().ledger().settled_cash().micros(), 6_000_000);
        Ok(())
    })
    .unwrap();
    assert_eq!(a.book().settled_cash().micros(), 6_000_000);
    assert_eq!(
        a.book().ledger(token(1)).unwrap().settled_shares().micros(),
        10_000_000
    );
}

#[test]
fn cash_is_global_but_share_reservations_and_discovery_are_scoped() {
    let mut a = account(10_000_000, 10_000_000, 8);
    for (id, token, side) in [
        (1, 1, Side::Buy),
        (2, 2, Side::Buy),
        (3, 1, Side::Sell),
        (4, 2, Side::Sell),
    ] {
        a.insert(order(id, token, side)).unwrap();
    }
    assert_eq!(a.available(token(1)).unwrap(), (6_000_000, 5_000_000));
    assert_eq!(a.available(token(2)).unwrap(), (6_000_000, 15_000_000));
    a.order_mut(&1).unwrap().cancel_confirmed().unwrap();
    a.order_mut(&1).unwrap().discovery.quantity = 2_500_000;
    assert_eq!(a.available(token(2)).unwrap(), (7_000_000, 15_000_000));
    // Format-1 journals supply their historical reservation as an explicit override.
    a.order_mut(&1).unwrap().legacy = Some(Hold::Cash(Micros::new(123)));
    assert_eq!(a.available(token(1)).unwrap(), (7_999_877, 5_000_000));
}

#[test]
fn wide_reserve_sum_keeps_representable_negative_truth() {
    let mut a = account(i64::MAX, 0, 8);
    for id in 1..=2 {
        a.insert(
            Record::new(
                OrderRisk::cash_ceiling(intent(id, 1, Side::Buy), Micros::new(i64::MAX)).unwrap(),
                Data::default(),
            )
            .unwrap(),
        )
        .unwrap();
    }
    assert!(a.reservations(token(1)).is_err());
    assert!(a.held_cash().is_err()); // Aggregate itself cannot be reported as i64.
    assert_eq!(a.available(token(1)).unwrap(), (-i64::MAX, 0));
    assert_eq!(a.free_cash().unwrap(), -i64::MAX);
    a.insert(order(3, 1, Side::Buy)).unwrap();
    a.order_mut(&3).unwrap().legacy = Some(Hold::Cash(Micros::new(1)));
    assert_eq!(a.available(token(1)).unwrap(), (i64::MIN, 0));
    a.order_mut(&3).unwrap().legacy = Some(Hold::Cash(Micros::new(2)));
    assert!(a.available(token(1)).is_err());
}

#[test]
fn admission_checks_identity_capacity_and_unmodified_preparation() {
    let mut a = account(10_000_000, 0, 1);
    assert!(a.insert(order(1, 3, Side::Buy)).is_err());
    let mut progressed = order(1, 1, Side::Buy);
    progressed
        .observe_state(OrderState::Unknown, 1_000_000, false)
        .unwrap();
    assert!(a.insert(progressed).is_err());
    let mut live = order(1, 1, Side::Buy);
    live.observe_state(OrderState::Live, 0, true).unwrap();
    assert!(a.insert(live).is_err());
    assert!(a.orders().is_empty());
    a.insert(order(1, 1, Side::Buy)).unwrap();
    assert!(a.insert(order(1, 1, Side::Buy)).is_err());
    assert!(a.insert(order(2, 1, Side::Buy)).is_err());
    assert_eq!(a.orders().len(), 1);
}

#[test]
fn retirement_retains_active_orders_and_only_accepts_known_late_executions() {
    let mut a = account(10_000_000, 0, 8);
    for id in 1..=3 {
        a.insert(order(id, 1, Side::Buy)).unwrap();
    }
    a.order_mut(&1)
        .unwrap()
        .observe_state(OrderState::Live, 0, true)
        .unwrap();
    let fill = fact(2, Settlement::Provisional);
    a.observe(fill).unwrap();
    a.order_mut(&2).unwrap().cancel_confirmed().unwrap();
    let before = snapshot(&a);
    assert!(a.retire(3, &[2]).is_err()); // Order 3 awaits delivery.
    assert_eq!(snapshot(&a), before);
    assert!(a.retire(2, &[]).is_err()); // Exact identities are part of the durable cut.
    assert_eq!(snapshot(&a), before);
    a.retire(2, &[2]).unwrap();
    assert!(a.orders().contains_key(&1));
    assert!(!a.orders().contains_key(&2));
    assert!(a.insert(order(2, 1, Side::Buy)).is_err());
    assert!(a.retire(1, &[]).is_err());
    let provisional = a.clone();
    a.observe(ExecutionFact {
        state: Settlement::Final,
        ..fill
    })
    .unwrap();
    assert_eq!(a.book().settled_cash().micros(), 8_000_000);
    a = provisional;

    a.observe(ExecutionFact {
        state: Settlement::Reversed,
        ..fill
    })
    .unwrap();
    assert_eq!(a.book().settled_cash().micros(), 10_000_000);
    let before = snapshot(&a);
    let unknown = ExecutionFact {
        key: ExecutionKey::new(IntentId::new(2).unwrap(), b"unseen").unwrap(),
        ..fill
    };
    assert!(a.observe(unknown).is_err());
    assert!(a
        .observe(ExecutionFact {
            instrument: token(2),
            ..fill
        })
        .is_err());
    assert_eq!(snapshot(&a), before);
    // A retained active order below the cut still owns its executions.
    a.observe(fact(1, Settlement::Final)).unwrap();
    a.order_mut(&1).unwrap().cancel_confirmed().unwrap();
    a.retire(2, &[1]).unwrap();
}

#[test]
fn matched_or_discovery_debt_prevents_retirement_and_archive_waits_for_owner() {
    let mut a = account(10_000_000, 0, 8);
    a.insert(order(1, 1, Side::Buy)).unwrap();
    a.order_mut(&1)
        .unwrap()
        .observe_state(OrderState::Canceled, 5_000_000, true)
        .unwrap();
    assert!(a.retire(1, &[1]).is_err());
    a.observe(fact(1, Settlement::Final)).unwrap();
    a.order_mut(&1).unwrap().discovery.cursor = true;
    assert!(a.retire(1, &[1]).is_err());
    a.order_mut(&1).unwrap().discovery.cursor = false;
    a.redeem(token(1), Micros::new(1_000_000)).unwrap();
    assert!(a.retire_redeemed(&[token(1)]).is_err());
    assert!(a.book().ledger(token(1)).is_ok());
    a.retire(1, &[1]).unwrap();
    let archive = a.retire_redeemed(&[token(1)]).unwrap();
    assert_eq!(archive.trades.len(), 1);
    assert!(a.book().ledger(token(1)).is_err());
}
