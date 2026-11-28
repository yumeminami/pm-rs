//! Identity and capacity affect money, so verify them against explicit balances.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{
    Effect, Evidence, Execution, ExecutionBook, ExecutionKey, Settlement, SettlementError,
};
use pm_types::{IntentId, Micros, Qty, Side};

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
    let mut book = ExecutionBook::new(Micros::new(10_000_000), Micros::new(0), 4).unwrap();
    let a = key(1, b"trade-1");
    let terms = buy(2_000_000);
    let opening = *book.ledger();
    assert_eq!(
        book.preview(a, terms, Settlement::Provisional, Evidence::Direct),
        Ok(Effect::Applied)
    );
    assert_eq!(*book.ledger(), opening);
    assert!(book.is_empty());
    book.observe(a, terms, Settlement::Provisional, Evidence::Direct)
        .unwrap();
    let saved = *book.ledger();
    assert_eq!(
        book.observe(a, terms, Settlement::Provisional, Evidence::Direct),
        Ok(Effect::Unchanged)
    );
    assert_eq!(
        book.observe(a, buy(1_000_000), Settlement::Final, Evidence::Direct),
        Err(SettlementError::ChangedExecution)
    );
    assert_eq!(*book.ledger(), saved);
    assert_eq!(book.len(), 1);
    // The same exchange match can contain allocations to two of our orders.
    book.observe(
        key(2, b"trade-1"),
        terms,
        Settlement::Final,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(book.len(), 2);
    assert_eq!(book.ledger().cash().unwrap().micros(), 5_980_000);
    assert_eq!(
        book.ledger().available_shares().unwrap().micros(),
        5_000_000
    );
    book.observe(a, terms, Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(
        book.ledger().available_shares().unwrap().micros(),
        10_000_000
    );
}

#[test]
fn capacity_retains_terminal_tombstones_and_still_allows_known_updates() {
    let mut book = ExecutionBook::new(Micros::new(10_000_000), Micros::new(0), 1).unwrap();
    let a = key(1, b"trade-1");
    let terms = buy(2_000_000);
    book.observe(a, terms, Settlement::Provisional, Evidence::Stream)
        .unwrap();
    let saved = *book.ledger();
    assert_eq!(
        book.observe(
            key(1, b"trade-2"),
            terms,
            Settlement::Final,
            Evidence::Direct
        ),
        Err(SettlementError::Capacity)
    );
    assert_eq!(*book.ledger(), saved);
    book.observe(a, terms, Settlement::Reversed, Evidence::Direct)
        .unwrap();
    assert_eq!(book.ledger().cash().unwrap().micros(), 10_000_000);
    assert_eq!(book.len(), 1);
    assert_eq!(
        book.observe(a, terms, Settlement::Provisional, Evidence::Stream),
        Ok(Effect::IgnoredLate)
    );
    assert_eq!(
        book.observe(
            key(1, b"trade-2"),
            terms,
            Settlement::Final,
            Evidence::Direct
        ),
        Err(SettlementError::Capacity)
    );
    assert_eq!(book.ledger().cash().unwrap().micros(), 10_000_000);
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
    let mut book = ExecutionBook::new(Micros::new(10_000_000), Micros::new(i64::MAX), 1).unwrap();
    let saved = *book.ledger();
    assert!(book
        .observe(
            key(1, b"overflow"),
            buy(2_000_000),
            Settlement::Final,
            Evidence::Direct
        )
        .is_err());
    assert!(book.is_empty());
    assert_eq!(*book.ledger(), saved);
    book.observe(
        key(1, b"already-reversed"),
        buy(2_000_000),
        Settlement::Reversed,
        Evidence::Direct,
    )
    .unwrap();
    assert_eq!(book.len(), 1);
    assert_eq!(*book.ledger(), saved);
}
