//! Hard-coded asset balances exercise settlement, fees, reordering and failures.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{
    Effect, Evidence, Execution, Settlement, SettlementError, SettlementLedger, Trade,
};
use pm_types::{Micros, Qty, Side, TypesError};
use Evidence::{Direct, Stream};
use Settlement::{Final, Provisional, Reversed};

fn execution(side: Side, cash: i64, shares: i64, cash_fee: i64, share_fee: i64) -> Execution {
    Execution::new(
        side,
        Micros::new(cash),
        Qty::new(shares).unwrap(),
        Micros::new(cash_fee),
        Micros::new(share_fee),
    )
    .unwrap()
}
fn ledger(cash: i64, shares: i64) -> SettlementLedger {
    SettlementLedger::new(Micros::new(cash), Micros::new(shares)).unwrap()
}
fn balances(
    book: &SettlementLedger,
    cash: i64,
    shares: i64,
    available_cash: i64,
    available_shares: i64,
) {
    assert_eq!(book.cash().unwrap().micros(), cash);
    assert_eq!(book.inventory().unwrap().micros(), shares);
    assert_eq!(book.available_cash().unwrap().micros(), available_cash);
    assert_eq!(book.available_shares().unwrap().micros(), available_shares);
}

#[test]
fn provisional_buy_cannot_fund_a_sell_and_fees_are_explicit() {
    let mut book = ledger(10_000_000, 0);
    let mut buy = Trade::new(execution(Side::Buy, 2_000_000, 5_000_000, 30_000, 100_000));
    assert_eq!(
        buy.observe(&mut book, Provisional, Stream),
        Ok(Effect::Applied)
    );
    balances(&book, 7_970_000, 4_900_000, 7_970_000, 0);
    assert_eq!(book.settled_cash().micros(), 10_000_000);
    assert_eq!(book.cash_fees().micros(), 30_000);
    assert_eq!(book.share_fees().micros(), 100_000);
    assert_eq!(
        buy.observe(&mut book, Final, Stream),
        Ok(Effect::VerifyDirectly)
    );
    balances(&book, 7_970_000, 4_900_000, 7_970_000, 0);
    assert_eq!(buy.observe(&mut book, Final, Direct), Ok(Effect::Applied));
    balances(&book, 7_970_000, 4_900_000, 7_970_000, 4_900_000);
    let saved = book;
    assert_eq!(buy.observe(&mut book, Final, Direct), Ok(Effect::Unchanged));
    assert_eq!(
        buy.observe(&mut book, Provisional, Stream),
        Ok(Effect::IgnoredLate)
    );
    assert_eq!(book, saved);
}

#[test]
fn provisional_sell_cannot_fund_a_buy_and_reversal_returns_all_assets() {
    let opening = ledger(1_000_000, 5_000_000);
    let mut book = opening;
    let mut sell = Trade::new(execution(Side::Sell, 2_400_000, 4_800_000, 40_000, 50_000));
    sell.observe(&mut book, Provisional, Direct).unwrap();
    balances(&book, 3_360_000, 150_000, 1_000_000, 150_000);
    assert_eq!(
        sell.observe(&mut book, Reversed, Stream),
        Ok(Effect::VerifyDirectly)
    );
    balances(&book, 3_360_000, 150_000, 1_000_000, 150_000);
    sell.observe(&mut book, Reversed, Direct).unwrap();
    assert_eq!(book, opening);
    assert_eq!(
        sell.observe(&mut book, Reversed, Direct),
        Ok(Effect::Unchanged)
    );
    assert_eq!(
        sell.observe(&mut book, Final, Stream),
        Ok(Effect::IgnoredLate)
    );
    assert_eq!(book, opening);
}

#[test]
fn first_stream_failure_keeps_exposure_until_direct_confirmation_or_reversal() {
    for terminal in [Final, Reversed] {
        let mut book = ledger(10_000_000, 0);
        let mut buy = Trade::new(execution(Side::Buy, 2_100_000, 5_000_000, 10_000, 0));
        assert_eq!(
            buy.observe(&mut book, Reversed, Stream),
            Ok(Effect::VerifyDirectly)
        );
        balances(&book, 7_890_000, 5_000_000, 7_890_000, 0);
        buy.observe(&mut book, terminal, Direct).unwrap();
        if terminal == Final {
            balances(&book, 7_890_000, 5_000_000, 7_890_000, 5_000_000);
        } else {
            assert_eq!(book, ledger(10_000_000, 0));
        }
    }
}

#[test]
fn the_first_direct_terminal_wins_and_conflicting_evidence_is_an_error() {
    for (first, contradictory) in [(Final, Reversed), (Reversed, Final)] {
        let mut book = ledger(10_000_000, 0);
        let mut buy = Trade::new(execution(Side::Buy, 2_000_000, 5_000_000, 0, 0));
        buy.observe(&mut book, first, Direct).unwrap();
        let before = (buy, book);
        assert_eq!(
            buy.observe(&mut book, contradictory, Direct),
            Err(SettlementError::ConflictingFinality)
        );
        assert_eq!((buy, book), before);
        assert_eq!(
            buy.observe(&mut book, Provisional, Direct),
            Ok(Effect::IgnoredLate)
        );
        assert_eq!((buy, book), before);
    }
}

#[test]
fn reordering_independent_settlements_preserves_balances() {
    let mut books = [ledger(10_000_000, 5_000_000); 2];
    for (book, order) in books.iter_mut().zip([[0, 1], [1, 0]]) {
        let mut trades = [
            Trade::new(execution(Side::Buy, 1_000_000, 3_000_000, 10_000, 0)),
            Trade::new(execution(Side::Sell, 2_000_000, 4_000_000, 20_000, 0)),
        ];
        for trade in &mut trades {
            trade.observe(book, Provisional, Stream).unwrap();
        }
        balances(book, 10_970_000, 4_000_000, 8_990_000, 1_000_000);
        for index in order {
            trades
                .get_mut(index)
                .unwrap()
                .observe(book, Final, Direct)
                .unwrap();
        }
        balances(book, 10_970_000, 4_000_000, 10_970_000, 4_000_000);
        assert_eq!(book.cash_fees().micros(), 30_000);
    }
    assert_eq!(books.first(), books.last());
}

#[test]
fn verified_deficits_remain_visible_instead_of_discarding_the_trade() {
    let mut book = ledger(1_000_000, 0);
    let mut buy = Trade::new(execution(Side::Buy, 2_000_000, 5_000_000, 10_000, 0));
    buy.observe(&mut book, Provisional, Direct).unwrap();
    balances(&book, -1_010_000, 5_000_000, -1_010_000, 0);
    buy.observe(&mut book, Reversed, Direct).unwrap();
    assert_eq!(book, ledger(1_000_000, 0));
}

#[test]
fn overflow_does_not_partly_book_cash_or_change_trade_state() {
    let mut book = ledger(i64::MAX, i64::MAX);
    let mut buy = Trade::new(execution(Side::Buy, 1, 1, 0, 0));
    let before = (book, buy);
    assert_eq!(
        buy.observe(&mut book, Final, Direct),
        Err(SettlementError::Amount(TypesError::Overflow))
    );
    assert_eq!((book, buy), before);
    let mut sell = Trade::new(execution(Side::Sell, 1, 1, 0, 0));
    let before = (book, sell);
    assert_eq!(
        sell.observe(&mut book, Provisional, Stream),
        Err(SettlementError::Amount(TypesError::Overflow))
    );
    assert_eq!((book, sell), before);
}

#[test]
fn invalid_fees_and_amount_overflow_are_rejected() {
    for (side, cash, shares, fee_cash, fee_shares) in [
        (Side::Buy, 0, 1, 0, 0),
        (Side::Buy, 1, 1, -1, 0),
        (Side::Buy, 1, 1, 0, 2),
        (Side::Sell, 1, 1, 2, 0),
        (Side::Buy, i64::MAX, 1, 1, 0),
        (Side::Sell, 1, i64::MAX, 0, 1),
    ] {
        assert!(Execution::new(
            side,
            Micros::new(cash),
            Qty::new(shares).unwrap(),
            Micros::new(fee_cash),
            Micros::new(fee_shares)
        )
        .is_err());
    }
}
