//! Cross-instrument conservation and failure atomicity for one cash owner.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
#![allow(clippy::disallowed_macros, reason = "Integration assertions")]
use pm_ledger::{
    Effect, Evidence, Execution, ExecutionKey, PortfolioBook, PortfolioError, Settlement,
    SettlementError,
};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side, TypesError};
fn instrument(id: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(id).unwrap()
}
fn key(order: u64) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(order).unwrap(), b"fill-1").unwrap()
}
fn execution(side: Side, cash: i64, shares: i64, fee: i64) -> Execution {
    Execution::new(
        side,
        Micros::new(cash),
        Qty::new(shares).unwrap(),
        Micros::new(fee),
        Micros::new(0),
    )
    .unwrap()
}
fn account(cash: i64) -> PortfolioBook {
    PortfolioBook::new(
        Micros::new(cash),
        &[
            (instrument("1"), Micros::new(0)),
            (instrument("2"), Micros::new(3_000_000)),
        ],
        4,
        8,
    )
    .unwrap()
}
#[test]
fn redemption_requires_finality_is_terminal_and_credits_exactly_once() {
    let id = instrument("1");
    let mut book = account(10_000_000);
    let buy = execution(Side::Buy, 4_000_000, 10_000_000, 20_000);
    book.observe(id, key(1), buy, Settlement::Provisional, Evidence::Direct)
        .unwrap();
    assert_eq!(
        book.redeem(id, Micros::new(1_000_000)),
        Err(PortfolioError::Unsettled)
    );
    assert_eq!(book.available_cash().unwrap().micros(), 5_980_000);
    book.observe(id, key(1), buy, Settlement::Final, Evidence::Direct)
        .unwrap();
    let redeemed = book.redeem(id, Micros::new(1_000_000)).unwrap();
    assert_eq!(redeemed.cash_micros, 10_000_000);
    assert_eq!(book.settled_cash().micros(), 15_980_000);
    assert_eq!(book.ledger(id).unwrap().inventory().unwrap().micros(), 0);
    assert_eq!(book.cash_fees().micros(), 20_000);
    assert_eq!(book.redeem(id, Micros::new(1_000_000)).unwrap(), redeemed);
    assert_eq!(
        book.observe(id, key(1), buy, Settlement::Final, Evidence::Direct)
            .unwrap(),
        Effect::Unchanged
    );
    assert_eq!(
        book.observe(id, key(1), buy, Settlement::Provisional, Evidence::Stream)
            .unwrap(),
        Effect::IgnoredLate
    );
    assert_eq!(
        book.observe(id, key(2), buy, Settlement::Final, Evidence::Direct),
        Err(PortfolioError::ClosedInstrument)
    );
    assert_eq!(
        book.redeem(id, Micros::new(0)),
        Err(PortfolioError::ChangedPayout)
    );
    assert!(book
        .observe(id, key(1), buy, Settlement::Reversed, Evidence::Direct)
        .is_err());
    assert_eq!(book.settled_cash().micros(), 15_980_000);
}
#[test]
fn split_payout_rounds_down_and_zero_payout_burns_losing_inventory() {
    let mut book = PortfolioBook::new(
        Micros::new(7),
        &[
            (instrument("1"), Micros::new(1_000_003)),
            (instrument("2"), Micros::new(7_000_000)),
        ],
        2,
        2,
    )
    .unwrap();
    assert_eq!(
        book.redeem(instrument("1"), Micros::new(500_000))
            .unwrap()
            .cash_micros,
        500_001
    );
    assert_eq!(
        book.redeem(instrument("2"), Micros::new(0))
            .unwrap()
            .shares_micros,
        7_000_000
    );
    assert_eq!(book.settled_cash().micros(), 500_008);
    assert_eq!(
        book.ledger(instrument("2"))
            .unwrap()
            .inventory()
            .unwrap()
            .micros(),
        0
    );
}
#[test]
fn a_payout_does_not_unlock_another_instruments_provisional_debit() {
    let mut book = account(10_000_000);
    book.observe(
        instrument("1"),
        key(1),
        execution(Side::Buy, 4_000_000, 10_000_000, 0),
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    book.observe(
        instrument("2"),
        key(2),
        execution(Side::Buy, 3_000_000, 7_000_000, 0),
        Settlement::Provisional,
        Evidence::Direct,
    )
    .unwrap();
    book.redeem(instrument("1"), Micros::new(1_000_000))
        .unwrap();
    assert_eq!(book.settled_cash().micros(), 16_000_000);
    assert_eq!(book.available_cash().unwrap().micros(), 13_000_000);
    assert_eq!(
        book.ledger(instrument("2"))
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        3_000_000
    );
    assert_eq!(
        book.ledger(instrument("2"))
            .unwrap()
            .inventory()
            .unwrap()
            .micros(),
        10_000_000
    );
}
#[test]
fn redemption_overflow_and_inventory_deficits_leave_both_assets_unchanged() {
    let id = instrument("2");
    let mut book = account(i64::MAX);
    assert_eq!(
        book.redeem(id, Micros::new(1_000_000)),
        Err(PortfolioError::Amount(TypesError::Overflow))
    );
    assert_eq!(book.settled_cash().micros(), i64::MAX);
    assert_eq!(
        book.ledger(id).unwrap().inventory().unwrap().micros(),
        3_000_000
    );
    let mut book = account(0);
    book.observe(
        id,
        key(1),
        execution(Side::Sell, 1_000_000, 4_000_000, 0),
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(
        book.redeem(id, Micros::new(0)),
        Err(PortfolioError::Unsettled)
    );
    assert_eq!(
        book.ledger(id).unwrap().inventory().unwrap().micros(),
        -1_000_000
    );
}
#[test]
fn either_instrument_sees_the_same_cash_and_provisional_credits_cannot_fund_orders() {
    let (up, down) = (instrument("1"), instrument("2"));
    let mut book = account(10_000_000);
    let buy = execution(Side::Buy, 4_000_000, 8_000_000, 100_000);
    assert_eq!(
        book.preview(up, key(1), buy, Settlement::Provisional, Evidence::Direct)
            .unwrap(),
        Effect::Applied
    );
    assert_eq!(book.available_cash().unwrap().micros(), 10_000_000);
    assert!(book.is_empty());
    book.observe(up, key(1), buy, Settlement::Provisional, Evidence::Direct)
        .unwrap();
    assert_eq!(book.available_cash().unwrap().micros(), 5_900_000);
    for id in [up, down] {
        assert_eq!(
            book.ledger(id).unwrap().available_cash().unwrap().micros(),
            5_900_000
        );
    }
    assert_eq!(
        book.ledger(up).unwrap().inventory().unwrap().micros(),
        8_000_000
    );
    assert_eq!(
        book.ledger(up)
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        0
    );
    let sell = execution(Side::Sell, 6_000_000, 3_000_000, 100_000);
    book.observe(
        down,
        key(2),
        sell,
        Settlement::Provisional,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(book.available_cash().unwrap().micros(), 5_900_000);
    assert_eq!(book.cash().unwrap().micros(), 11_800_000);
    assert_eq!(
        book.ledger(down)
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        0
    );
    book.observe(down, key(2), sell, Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(book.available_cash().unwrap().micros(), 11_800_000);
    assert_eq!(
        book.observe(down, key(2), sell, Settlement::Final, Evidence::Direct)
            .unwrap(),
        Effect::Unchanged
    );
    book.observe(up, key(1), buy, Settlement::Reversed, Evidence::Direct)
        .unwrap();
    assert_eq!(book.available_cash().unwrap().micros(), 15_900_000);
    assert_eq!(book.ledger(up).unwrap().inventory().unwrap().micros(), 0);
    assert_eq!(book.cash_fees().micros(), 100_000);
    assert_eq!(book.len(), 2);
}
#[test]
fn execution_identity_cannot_change_instrument_or_economic_terms() {
    let mut book = account(10_000_000);
    let (up, down) = (instrument("1"), instrument("2"));
    let buy = execution(Side::Buy, 1_000_000, 2_000_000, 0);
    book.observe(up, key(1), buy, Settlement::Provisional, Evidence::Direct)
        .unwrap();
    let before = (
        book.ledger(up).unwrap(),
        book.ledger(down).unwrap(),
        book.len(),
    );
    assert_eq!(
        book.observe(down, key(1), buy, Settlement::Final, Evidence::Direct),
        Err(PortfolioError::ChangedInstrument)
    );
    assert_eq!(
        book.observe(
            up,
            key(1),
            execution(Side::Buy, 1_000_001, 2_000_000, 0),
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::Settlement(
            SettlementError::ChangedExecution
        ))
    );
    assert_eq!(
        (
            book.ledger(up).unwrap(),
            book.ledger(down).unwrap(),
            book.len()
        ),
        before
    );
    assert_eq!(book.trade(&key(1)).unwrap().instrument(), up);
}
#[test]
fn overflow_changes_neither_cash_nor_inventory_nor_identity() {
    let mut book = account(i64::MAX);
    let down = instrument("2");
    let sell = execution(Side::Sell, 1, 1, 0);
    let before = book.ledger(down).unwrap();
    assert_eq!(
        book.observe(down, key(1), sell, Settlement::Final, Evidence::Direct),
        Err(PortfolioError::Settlement(SettlementError::Amount(
            TypesError::Overflow
        )))
    );
    assert_eq!(book.ledger(down).unwrap(), before);
    assert!(book.trade(&key(1)).is_none());
    assert!(book.is_empty());
}
#[test]
fn unknown_instruments_and_capacity_exhaustion_do_not_create_rows() {
    let up = instrument("1");
    let down = instrument("2");
    let mut book = PortfolioBook::new(Micros::new(10), &[(up, Micros::new(1))], 2, 1).unwrap();
    let buy = execution(Side::Buy, 1, 1, 0);
    assert_eq!(
        book.observe(down, key(1), buy, Settlement::Final, Evidence::Direct),
        Err(PortfolioError::UnknownInstrument)
    );
    assert!(book.is_empty());
    book.register(down).unwrap();
    assert_eq!(
        book.register(down),
        Err(PortfolioError::DuplicateInstrument)
    );
    assert_eq!(
        book.register(instrument("3")),
        Err(PortfolioError::Capacity)
    );
    book.observe(up, key(1), buy, Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(
        book.observe(down, key(2), buy, Settlement::Final, Evidence::Direct),
        Err(PortfolioError::Capacity)
    );
    assert_eq!(book.available_cash().unwrap().micros(), 9);
    assert_eq!(book.ledger(down).unwrap().inventory().unwrap().micros(), 0);
    // Capacity does not prevent repeat evidence for a retained execution.
    assert_eq!(
        book.observe(up, key(1), buy, Settlement::Final, Evidence::Direct)
            .unwrap(),
        Effect::Unchanged
    );
}
#[test]
fn stream_finality_does_not_make_cash_spendable_and_conflicting_finality_is_atomic() {
    let mut book = account(10_000_000);
    let down = instrument("2");
    let sell = execution(Side::Sell, 6_000_000, 3_000_000, 0);
    assert_eq!(
        book.observe(down, key(1), sell, Settlement::Final, Evidence::Stream)
            .unwrap(),
        Effect::VerifyDirectly
    );
    assert_eq!(book.available_cash().unwrap().micros(), 10_000_000);
    book.observe(down, key(1), sell, Settlement::Final, Evidence::Direct)
        .unwrap();
    let before = book.ledger(down).unwrap();
    assert_eq!(
        book.observe(down, key(1), sell, Settlement::Reversed, Evidence::Direct),
        Err(PortfolioError::Settlement(
            SettlementError::ConflictingFinality
        ))
    );
    assert_eq!(book.ledger(down).unwrap(), before);
}
#[test]
fn verified_deficits_are_shared_and_a_discarded_clone_cannot_mutate_the_owner() {
    let book = account(1_000_000);
    let mut plan = book.clone();
    plan.observe(
        instrument("1"),
        key(1),
        execution(Side::Buy, 2_000_000, 4_000_000, 0),
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(plan.available_cash().unwrap().micros(), -1_000_000);
    assert_eq!(
        plan.ledger(instrument("2"))
            .unwrap()
            .available_cash()
            .unwrap()
            .micros(),
        -1_000_000
    );
    assert_eq!(book.available_cash().unwrap().micros(), 1_000_000);
    assert!(book.is_empty());
    assert_eq!(
        book.ledger(instrument("1"))
            .unwrap()
            .inventory()
            .unwrap()
            .micros(),
        0
    );
}
