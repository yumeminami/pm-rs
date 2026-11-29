//! Terminal overlays preserve canonical retry semantics without rebooking funds.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{
    Evidence, Execution, ExecutionKey, PortfolioBook, PortfolioError, Settlement, SettlementError,
};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side};

fn token(n: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(n).unwrap()
}
fn key(n: u64) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(n).unwrap(), b"exact-execution-identity").unwrap()
}
fn fill(side: Side, cash: i64) -> Execution {
    Execution::new(
        side,
        Micros::new(cash),
        Qty::new(10).unwrap(),
        Micros::new(1),
        Micros::new(1),
    )
    .unwrap()
}
fn account() -> PortfolioBook {
    PortfolioBook::new(
        Micros::new(1_000),
        &[
            (token("1"), Micros::new(100)),
            (token("2"), Micros::new(100)),
        ],
        3,
        2,
    )
    .unwrap()
}
fn money(book: &PortfolioBook) -> Vec<i64> {
    let mut out = vec![
        book.cash().unwrap().micros(),
        book.available_cash().unwrap().micros(),
        book.cash_fees().micros(),
    ];
    for id in [token("1"), token("2")] {
        let view = book.ledger(id).unwrap();
        out.extend([
            view.inventory().unwrap().micros(),
            view.available_shares().unwrap().micros(),
            view.share_fees().micros(),
        ]);
    }
    out
}

#[test]
fn terminal_retry_matrix_matches_resident_book_at_capacity() {
    for side in [Side::Buy, Side::Sell] {
        for terminal in [Settlement::Final, Settlement::Reversed] {
            let terms = fill(side, 20);
            let mut resident = account();
            resident
                .observe(token("1"), key(1), terms, terminal, Evidence::Direct)
                .unwrap();
            resident
                .observe(
                    token("2"),
                    key(2),
                    fill(Side::Buy, 40),
                    Settlement::Provisional,
                    Evidence::Direct,
                )
                .unwrap();
            let mut history = resident.clone();
            let before = money(&history);
            let retired = history.retire_terminal(&key(1)).unwrap();
            assert_eq!(before, money(&history));
            assert_eq!(history.len(), 1);
            // Fill the freed resident slot; the overlay remains the only extra row.
            history
                .observe(
                    token("1"),
                    key(3),
                    fill(Side::Buy, 2),
                    Settlement::Final,
                    Evidence::Direct,
                )
                .unwrap();
            let mut reference = PortfolioBook::new(
                Micros::new(1_000),
                &[
                    (token("1"), Micros::new(100)),
                    (token("2"), Micros::new(100)),
                ],
                3,
                3,
            )
            .unwrap();
            reference
                .observe(token("1"), key(1), terms, terminal, Evidence::Direct)
                .unwrap();
            reference
                .observe(
                    token("2"),
                    key(2),
                    fill(Side::Buy, 40),
                    Settlement::Provisional,
                    Evidence::Direct,
                )
                .unwrap();
            reference
                .observe(
                    token("1"),
                    key(3),
                    fill(Side::Buy, 2),
                    Settlement::Final,
                    Evidence::Direct,
                )
                .unwrap();
            assert_eq!(money(&history), money(&reference));
            for reported in [
                Settlement::Provisional,
                Settlement::Final,
                Settlement::Reversed,
            ] {
                for evidence in [Evidence::Direct, Evidence::Stream] {
                    let mut old = reference.clone();
                    let mut new = history.clone();
                    new.attach_terminal(key(1), token("1"), terms, terminal)
                        .unwrap();
                    assert_eq!(new.len(), 2);
                    assert_eq!(new.trades().count(), 2);
                    assert_eq!(new.trade(&key(1)), Some(&retired));
                    assert_eq!(
                        new.observe_change(token("1"), key(1), terms, reported, evidence),
                        old.observe_change(token("1"), key(1), terms, reported, evidence)
                    );
                    assert_eq!(money(&new), money(&old));
                    assert_eq!(new.detach_terminal(&key(1)).unwrap(), retired);
                    assert!(new.historical_attached().is_none());
                    assert!(new.trade(&key(1)).is_none());
                    assert_eq!(new.len(), 2);
                }
            }
        }
    }
}

#[test]
fn only_terminal_history_can_attach_and_it_cannot_authorize_other_mutations() {
    let terms = fill(Side::Buy, 20);
    let mut book = account();
    book.observe(
        token("1"),
        key(1),
        terms,
        Settlement::Provisional,
        Evidence::Direct,
    )
    .unwrap();
    let before = money(&book);
    assert_eq!(
        book.retire_terminal(&key(1)),
        Err(PortfolioError::Unsettled)
    );
    assert_eq!(
        book.retire_terminal(&key(2)),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.attach_terminal(key(1), token("1"), terms, Settlement::Final),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.attach_terminal(key(2), token("1"), terms, Settlement::Provisional),
        Err(PortfolioError::Unsettled)
    );
    assert_eq!(
        book.attach_terminal(key(2), token("9"), terms, Settlement::Final),
        Err(PortfolioError::UnknownInstrument)
    );
    assert_eq!(money(&book), before);
    book.observe(
        token("1"),
        key(1),
        terms,
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    let retired = book.retire_terminal(&key(1)).unwrap();
    let before = money(&book);
    book.attach_terminal(key(1), token("1"), terms, Settlement::Final)
        .unwrap();
    assert_eq!(
        book.attach_terminal(key(2), token("1"), terms, Settlement::Final),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.observe(
            token("1"),
            key(2),
            terms,
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.retire_terminal(&key(2)),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.retire_redeemed(&[token("1")]),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.register(token("3")),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.redeem(token("1"), Micros::new(1_000_000)),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.convert_inventory(&[(token("1"), Micros::new(1))], Micros::new(1)),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.detach_terminal(&key(2)),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.observe(
            token("2"),
            key(1),
            terms,
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::ChangedInstrument)
    );
    assert_eq!(
        book.observe(
            token("1"),
            key(1),
            fill(Side::Buy, 21),
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::Settlement(
            SettlementError::ChangedExecution
        ))
    );
    assert_eq!(money(&book), before);
    assert_eq!(book.detach_terminal(&key(1)).unwrap(), retired);
    assert_eq!(
        book.detach_terminal(&key(1)),
        Err(PortfolioError::HistoricalExecution)
    );
}

#[test]
fn exact_key_bytes_are_recoverable_without_truncation() {
    let bytes = [b'z'; 128];
    let full = ExecutionKey::new(IntentId::new(7).unwrap(), &bytes).unwrap();
    assert_eq!(full.trade_id().unwrap(), bytes);
    assert_eq!(
        ExecutionKey::new(full.order(), full.trade_id().unwrap()).unwrap(),
        full
    );
    assert_ne!(key(1), key(2));
    assert_ne!(
        key(1),
        ExecutionKey::new(key(1).order(), b"exact-execution-identit").unwrap()
    );
}
