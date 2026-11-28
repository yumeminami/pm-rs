//! Identity and capacity affect money, so verify them against explicit balances.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{
    Effect, Evidence, Execution, ExecutionKey, PortfolioBook, PortfolioError, Settlement,
    SettlementError,
};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side};
fn instrument() -> InstrumentId {
    InstrumentId::from_decimal_str("1234").unwrap()
}
fn account(cash: Micros, shares: Micros, capacity: usize) -> PortfolioBook {
    PortfolioBook::new(cash, &[(instrument(), shares)], 1, capacity).unwrap()
}

fn key(order: u64, id: &[u8]) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(order).unwrap(), id).unwrap()
}
fn buy(cash: i64) -> Execution {
    Execution::new(
        Side::Buy,
        Micros::new(cash),
        Qty::new(5_000_000).unwrap(),
        Micros::new(10_000),
        Micros::new(0),
    )
    .unwrap()
}

#[test]
fn full_identity_deduplicates_and_changed_economics_cannot_replace_a_fill() {
    let mut book = account(Micros::new(10_000_000), Micros::new(0), 4);
    let a = key(1, b"trade-1");
    let terms = buy(2_000_000);
    let opening = book.ledger(instrument()).unwrap();
    assert_eq!(
        book.preview(
            instrument(),
            a,
            terms,
            Settlement::Provisional,
            Evidence::Direct
        ),
        Ok(Effect::Applied)
    );
    assert_eq!(book.ledger(instrument()).unwrap(), opening);
    assert!(book.is_empty());
    book.observe(
        instrument(),
        a,
        terms,
        Settlement::Provisional,
        Evidence::Direct,
    )
    .unwrap();
    let saved = book.ledger(instrument()).unwrap();
    assert_eq!(
        book.observe(
            instrument(),
            a,
            terms,
            Settlement::Provisional,
            Evidence::Direct
        ),
        Ok(Effect::Unchanged)
    );
    assert_eq!(
        book.observe(
            instrument(),
            a,
            buy(1_000_000),
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::Settlement(
            SettlementError::ChangedExecution
        ))
    );
    assert_eq!(book.ledger(instrument()).unwrap(), saved);
    assert_eq!(book.len(), 1);
    // The same exchange match can contain allocations to two of our orders.
    book.observe(
        instrument(),
        key(2, b"trade-1"),
        terms,
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(book.len(), 2);
    assert_eq!(
        book.ledger(instrument()).unwrap().cash().unwrap().micros(),
        5_980_000
    );
    assert_eq!(
        book.ledger(instrument())
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        5_000_000
    );
    book.observe(instrument(), a, terms, Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(
        book.ledger(instrument())
            .unwrap()
            .available_shares()
            .unwrap()
            .micros(),
        10_000_000
    );
}

#[test]
fn capacity_retains_terminal_tombstones_and_still_allows_known_updates() {
    let mut book = account(Micros::new(10_000_000), Micros::new(0), 1);
    let a = key(1, b"trade-1");
    let terms = buy(2_000_000);
    book.observe(
        instrument(),
        a,
        terms,
        Settlement::Provisional,
        Evidence::Stream,
    )
    .unwrap();
    let saved = book.ledger(instrument()).unwrap();
    assert_eq!(
        book.observe(
            instrument(),
            key(1, b"trade-2"),
            terms,
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::Capacity)
    );
    assert_eq!(book.ledger(instrument()).unwrap(), saved);
    book.observe(
        instrument(),
        a,
        terms,
        Settlement::Reversed,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(
        book.ledger(instrument()).unwrap().cash().unwrap().micros(),
        10_000_000
    );
    assert_eq!(book.len(), 1);
    assert_eq!(
        book.observe(
            instrument(),
            a,
            terms,
            Settlement::Provisional,
            Evidence::Stream
        ),
        Ok(Effect::IgnoredLate)
    );
    assert_eq!(
        book.observe(
            instrument(),
            key(1, b"trade-2"),
            terms,
            Settlement::Final,
            Evidence::Direct
        ),
        Err(PortfolioError::Capacity)
    );
    assert_eq!(
        book.ledger(instrument()).unwrap().cash().unwrap().micros(),
        10_000_000
    );
}

#[test]
fn rejected_keys_are_not_truncated_and_failed_booking_keeps_the_slot_free() {
    let order = IntentId::new(1).unwrap();
    for text in [
        b"".as_slice(),
        b"with space",
        b"with\nnewline",
        &[b'x'; 129],
    ] {
        assert!(ExecutionKey::new(order, text).is_err());
    }
    assert!(ExecutionKey::new(order, &[b'x'; 128]).is_ok());
    assert_ne!(key(1, b"ab"), key(1, b"abc"));
    let mut book = account(Micros::new(10_000_000), Micros::new(i64::MAX), 1);
    let saved = book.ledger(instrument()).unwrap();
    assert!(book
        .observe(
            instrument(),
            key(1, b"overflow"),
            buy(2_000_000),
            Settlement::Final,
            Evidence::Direct
        )
        .is_err());
    assert!(book.is_empty());
    assert_eq!(book.ledger(instrument()).unwrap(), saved);
    book.observe(
        instrument(),
        key(1, b"already-reversed"),
        buy(2_000_000),
        Settlement::Reversed,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(book.len(), 1);
    assert_eq!(book.ledger(instrument()).unwrap(), saved);
}
