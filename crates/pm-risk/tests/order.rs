//! Explicit amount oracles for the common financial owner and ledger boundary.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{Evidence, Execution, ExecutionKey, PortfolioBook, Settlement};
use pm_risk::{Discovery, Hold, OrderRisk};
use pm_types::{
    BuyBudget, InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, TypesError,
    UnixSeconds,
};

fn token(n: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(n).unwrap()
}
fn intent(side: Side) -> Intent {
    Intent::new(
        IntentId::new(1).unwrap(),
        token("1"),
        side,
        Price::new(4400),
        Qty::new(5_000_000).unwrap(),
        OrderType::Gtd,
        UnixSeconds::new(2000),
    )
    .unwrap()
}
fn book() -> PortfolioBook {
    PortfolioBook::new(
        Micros::new(10_000_000),
        &[(token("1"), Micros::new(0)), (token("2"), Micros::new(0))],
        2,
        8,
    )
    .unwrap()
}
fn key(n: &[u8]) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(1).unwrap(), n).unwrap()
}
fn terms(side: Side, cash: i64, shares: i64, cash_fee: i64, share_fee: i64) -> Execution {
    Execution::new(
        side,
        Micros::new(cash),
        Qty::new(shares).unwrap(),
        Micros::new(cash_fee),
        Micros::new(share_fee),
    )
    .unwrap()
}
fn held(risk: &OrderRisk) -> i64 {
    match risk.hold(Discovery::default()).unwrap() {
        Hold::Cash(n) => n.micros(),
        Hold::Shares(n) => n.map_or(0, Qty::micros),
    }
}
#[test]
fn historical_checkpoint_preserves_revision_debt_and_rejects_invalid_totals() {
    let mut ledger = book();
    let mut risk = OrderRisk::cash_ceiling(intent(Side::Buy), Micros::new(2_400_000)).unwrap();
    risk.close();
    let execution = terms(Side::Buy, 400_000, 1_000_000, 1000, 0);
    let first = ledger
        .observe_change(
            token("1"),
            key(b"late"),
            execution,
            Settlement::Provisional,
            Evidence::Direct,
        )
        .unwrap();
    risk.observe_execution(first).unwrap();
    let mut restored = OrderRisk::from_checkpoint(risk.checkpoint()).unwrap();
    assert_eq!(restored, risk);
    assert!(restored.observe_execution(first).is_err());
    let reversed = ledger
        .observe_change(
            token("1"),
            key(b"late"),
            execution,
            Settlement::Reversed,
            Evidence::Direct,
        )
        .unwrap();
    restored.observe_execution(reversed).unwrap();
    assert!(restored.needs_reconcile());
    assert_eq!(
        OrderRisk::from_checkpoint(restored.checkpoint()).unwrap(),
        restored
    );
    let valid = restored.checkpoint();
    for invalid in [
        pm_risk::OrderRiskCheckpoint {
            execution_revision: 0,
            ..valid
        },
        pm_risk::OrderRiskCheckpoint {
            totals: pm_risk::ExecutionTotals {
                net: 2_000_000,
                ..valid.totals
            },
            ..valid
        },
        pm_risk::OrderRiskCheckpoint {
            totals: pm_risk::ExecutionTotals {
                cash_fees: -1,
                ..valid.totals
            },
            ..valid
        },
        pm_risk::OrderRiskCheckpoint {
            totals: pm_risk::ExecutionTotals {
                gross_cash: None,
                ..valid.totals
            },
            ..valid
        },
    ] {
        assert!(OrderRisk::from_checkpoint(invalid).is_err());
    }
}
#[test]
fn terminal_order_retains_missing_money_and_reversal_requires_direct_reconciliation() {
    let mut risk = OrderRisk::new(
        intent(Side::Buy),
        Micros::new(100_000),
        Micros::new(100_000),
    )
    .unwrap();
    let mut ledger = book();
    assert_eq!(held(&risk), 2_300_000);
    risk.observe_matched(2_500_000).unwrap();
    assert_eq!(held(&risk), 2_300_000);
    risk.close();
    assert_eq!(held(&risk), 1_200_000);
    assert!(risk.pending(Discovery::default()));
    let execution = terms(Side::Buy, 1_000_000, 2_500_000, 30_000, 50_000);
    let change = ledger
        .observe_change(
            token("1"),
            key(b"a"),
            execution,
            Settlement::Final,
            Evidence::Stream,
        )
        .unwrap();
    risk.observe_execution(change).unwrap();
    assert_eq!(held(&risk), 0);
    assert!(!risk.pending(Discovery::default()));
    assert_eq!(
        ledger
            .ledger(token("1"))
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        0
    );
    assert_eq!(ledger.cash().unwrap().micros(), 8_970_000);
    let change = ledger
        .observe_change(
            token("1"),
            key(b"a"),
            execution,
            Settlement::Reversed,
            Evidence::Direct,
        )
        .unwrap();
    risk.observe_execution(change).unwrap();
    assert_eq!(held(&risk), 2_270_000);
    assert_eq!(ledger.cash().unwrap().micros(), 10_000_000);
    assert_eq!(risk.totals().net, 0);
    assert_eq!(risk.totals().gross, 2_500_000);
    assert_eq!(risk.totals().cash_fees, 30_000);
    for (state, source) in [
        (Settlement::Reversed, Evidence::Direct),
        (Settlement::Final, Evidence::Stream),
    ] {
        let unchanged = risk;
        risk.observe_execution(
            ledger
                .observe_change(token("1"), key(b"a"), execution, state, source)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(risk.totals(), unchanged.totals());
        assert_eq!(held(&risk), held(&unchanged));
        assert_eq!(risk.needs_reconcile(), unchanged.needs_reconcile());
    }
    risk.reconciled();
    assert_eq!(held(&risk), 0);
    assert!(risk.pending(Discovery {
        quantity: 3_000_000,
        ..Discovery::default()
    }));
    assert!(risk.pending(Discovery {
        cursor: true,
        ..Discovery::default()
    }));
    assert_eq!(
        risk.hold(Discovery {
            quantity: 3_000_000,
            cursor: true,
            pending: true
        })
        .unwrap(),
        Hold::Cash(Micros::new(1_170_000))
    );
}
#[test]
fn collateral_budget_and_discovery_hold_the_unspent_cash_until_evidence_is_complete() {
    let request = Intent::buy_budget(
        IntentId::new(1).unwrap(),
        token("1"),
        BuyBudget::new(Micros::new(2_200_000), Price::new(4300), Price::new(100)).unwrap(),
        OrderType::Fak,
    )
    .unwrap();
    let mut risk = OrderRisk::new(request, Micros::new(100_000), Micros::new(0)).unwrap();
    let mut ledger = book();
    assert_eq!(risk.totals().gross_cash, None);
    assert_eq!(held(&risk), 2_300_000);
    risk.observe_matched(5_500_000).unwrap();
    risk.close();
    risk.observe_execution(
        ledger
            .observe_change(
                token("1"),
                key(b"a"),
                terms(Side::Buy, 1_100_000, 2_750_000, 20_000, 0),
                Settlement::Final,
                Evidence::Direct,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(held(&risk), 1_180_000);
    risk.observe_execution(
        ledger
            .observe_change(
                token("1"),
                key(b"b"),
                terms(Side::Buy, 1_100_000, 2_750_000, 10_000, 0),
                Settlement::Final,
                Evidence::Direct,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(held(&risk), 0);
    assert_eq!(risk.totals().gross_cash, Some(2_200_000));
    assert_eq!(
        risk.hold(Discovery {
            cursor: true,
            ..Discovery::default()
        })
        .unwrap(),
        Hold::Cash(Micros::new(70_000))
    );
    assert_eq!(
        risk.hold(Discovery {
            pending: true,
            ..Discovery::default()
        })
        .unwrap(),
        Hold::Cash(Micros::new(70_000))
    );
    assert_eq!(ledger.cash().unwrap().micros(), 7_770_000);
}
#[test]
fn a_cash_ceiling_keeps_rounding_allowance_and_exposes_exhaustion() {
    assert_eq!(
        OrderRisk::cash_ceiling(intent(Side::Buy), Micros::new(2_199_999)),
        Err(TypesError::OutOfRange)
    );
    assert_eq!(
        OrderRisk::cash_ceiling(intent(Side::Sell), Micros::new(2_208_192)),
        Err(TypesError::OutOfRange)
    );
    let mut risk = OrderRisk::cash_ceiling(intent(Side::Buy), Micros::new(2_208_192)).unwrap();
    let mut ledger = book();
    let execution = terms(Side::Buy, 1_000_000, 2_500_000, 4000, 0);
    let change = ledger
        .projected(
            token("1"),
            key(b"a"),
            execution,
            Settlement::Provisional,
            Evidence::Direct,
        )
        .unwrap();
    let projected = risk.projected(change).unwrap();
    assert_eq!(held(&risk), 2_208_192);
    assert_eq!(held(&projected), 1_204_192);
    risk.observe_execution(
        ledger
            .observe_change(
                token("1"),
                key(b"a"),
                execution,
                Settlement::Provisional,
                Evidence::Direct,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(risk, projected);
    let saved = risk;
    assert_eq!(
        risk.observe_execution(change),
        Err(TypesError::InvalidTransition)
    );
    assert_eq!(risk, saved);
    assert!(risk.within_ceiling().unwrap());
    let overrun = ledger
        .projected(
            token("1"),
            key(b"b"),
            terms(Side::Buy, 1_300_000, 3_000_000, 0, 0),
            Settlement::Provisional,
            Evidence::Direct,
        )
        .unwrap();
    assert!(!risk.projected(overrun).unwrap().within_ceiling().unwrap());
    assert_eq!(risk.spent().unwrap().micros(), 1_004_000);
    risk.close();
    assert_eq!(held(&risk), 0);
    assert_eq!(ledger.available_cash().unwrap().micros(), 8_996_000);
    assert_eq!(
        ledger
            .ledger(token("1"))
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        0
    );
}
#[test]
fn sells_reserve_unfilled_shares_and_the_remaining_share_fee() {
    let mut risk = OrderRisk::new(
        intent(Side::Sell),
        Micros::new(50_000),
        Micros::new(100_000),
    )
    .unwrap();
    let mut ledger = book();
    assert_eq!(held(&risk), 5_100_000);
    risk.observe_execution(
        ledger
            .observe_change(
                token("1"),
                key(b"a"),
                terms(Side::Sell, 1_250_000, 2_500_000, 5000, 30_000),
                Settlement::Provisional,
                Evidence::Direct,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(held(&risk), 2_570_000);
    assert_eq!(risk.totals().gross_cash, None);
    risk.observe_matched(4_000_000).unwrap();
    assert_eq!(risk.spent(), Err(TypesError::OutOfRange));
    risk.close();
    assert_eq!(held(&risk), 1_570_000);
    let before = risk;
    assert_eq!(risk.observe_matched(3_000_000), Err(TypesError::OutOfRange));
    assert_eq!(risk, before);
}
#[test]
fn first_seen_reversal_keeps_gross_fees_without_creating_net_progress() {
    let mut risk = OrderRisk::new(intent(Side::Buy), Micros::new(100_000), Micros::new(0)).unwrap();
    let mut ledger = book();
    risk.observe_execution(
        ledger
            .observe_change(
                token("1"),
                key(b"a"),
                terms(Side::Buy, 2_000_000, 5_000_000, 30_000, 0),
                Settlement::Reversed,
                Evidence::Direct,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(risk.totals().gross, 5_000_000);
    assert_eq!(risk.totals().net, 0);
    assert_eq!(risk.totals().reversed, 1);
    assert_eq!(held(&risk), 2_270_000);
    assert_eq!(ledger.cash().unwrap().micros(), 10_000_000);
    risk.close();
    assert_eq!(held(&risk), 2_270_000);
    risk.reconciled();
    assert_eq!(held(&risk), 0);
}
#[test]
fn wrong_identity_and_overflow_leave_risk_and_uncommitted_money_unchanged() {
    let mut risk = OrderRisk::new(intent(Side::Buy), Micros::new(0), Micros::new(0)).unwrap();
    let mut ledger = book();
    for (instrument, order, side) in [
        (token("2"), 1, Side::Buy),
        (token("1"), 2, Side::Buy),
        (token("1"), 1, Side::Sell),
    ] {
        let before = risk;
        let change = ledger
            .projected(
                instrument,
                ExecutionKey::new(IntentId::new(order).unwrap(), b"wrong").unwrap(),
                terms(side, 100_000, 1_000_000, 0, 0),
                Settlement::Final,
                Evidence::Direct,
            )
            .unwrap();
        assert_eq!(
            risk.observe_execution(change),
            Err(TypesError::UnknownOrder)
        );
        assert_eq!(risk, before);
        assert!(ledger.is_empty());
    }
    let huge = terms(Side::Buy, 100_000, i64::MAX - 10, 0, 0);
    for state in [Settlement::Provisional, Settlement::Reversed] {
        risk.observe_execution(
            ledger
                .observe_change(token("1"), key(b"huge"), huge, state, Evidence::Direct)
                .unwrap(),
        )
        .unwrap();
    }
    let before = risk;
    let change = ledger
        .projected(
            token("1"),
            key(b"overflow"),
            terms(Side::Buy, 1, 20, 0, 0),
            Settlement::Final,
            Evidence::Direct,
        )
        .unwrap();
    assert_eq!(risk.observe_execution(change), Err(TypesError::Overflow));
    assert_eq!(risk, before);
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger.cash().unwrap().micros(), 10_000_000);
}
#[test]
fn signed_deltas_recover_the_original_gross_terms_even_at_zero_net_and_integer_bounds() {
    for (side, cash, shares, cash_fee, share_fee) in [
        (Side::Buy, i64::MAX - 3, i64::MAX, 3, i64::MAX),
        (Side::Sell, 3, i64::MAX - 1, 3, 1),
        (Side::Buy, 2_000_000, 5_000_000, 30_000, 100_000),
        (Side::Sell, 2_200_000, 4_900_000, 20_000, 0),
    ] {
        let execution = terms(side, cash, shares, cash_fee, share_fee);
        assert_eq!(execution.side(), side);
        assert_eq!(execution.gross_cash().unwrap().micros(), cash);
        assert_eq!(execution.gross_shares().unwrap().micros(), shares);
    }
}
