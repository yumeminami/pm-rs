//! Canonical transitions, preview isolation and fresh shared-cash preflight.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{
    Effect, Evidence, Execution, ExecutionKey, PortfolioBook, PortfolioError, Settlement,
    SettlementError,
};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side, TypesError};

fn id(value: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(value).unwrap()
}
fn key(order: u64) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(order).unwrap(), b"allocation").unwrap()
}
fn buy() -> Execution {
    Execution::new(
        Side::Buy,
        Micros::new(2_000_000),
        Qty::new(5_000_000).unwrap(),
        Micros::new(30_000),
        Micros::new(100_000),
    )
    .unwrap()
}
fn account(shares: i64, capacity: usize) -> PortfolioBook {
    PortfolioBook::new(
        Micros::new(10_000_000),
        &[(id("1"), Micros::new(shares)), (id("2"), Micros::new(0))],
        2,
        capacity,
    )
    .unwrap()
}

#[test]
fn claimed_stream_finality_never_replaces_the_canonical_state() {
    let mut book = account(0, 1);
    let opening = book.ledger(id("1")).unwrap();
    let preview = book
        .projected(id("1"), key(1), buy(), Settlement::Final, Evidence::Stream)
        .unwrap();
    assert_eq!(preview.before(), None);
    assert!(preview.is_new());
    assert!(!preview.reversed());
    assert_eq!(preview.state(), Some(Settlement::Provisional));
    assert_eq!(preview.effect(), Effect::VerifyDirectly);
    assert_eq!(book.inventory_revision(id("2")), 0);
    assert_eq!(preview.ledger().cash().unwrap().micros(), 7_970_000);
    assert_eq!(preview.ledger().inventory().unwrap().micros(), 4_900_000);
    assert_eq!(preview.ledger().available_shares().unwrap().micros(), 0);
    assert_eq!(preview.ledger().settled_cash().micros(), 10_000_000);
    assert!(book.is_empty());
    assert_eq!(book.ledger(id("1")).unwrap(), opening);
    assert_eq!(
        book.observe_change(id("1"), key(1), buy(), Settlement::Final, Evidence::Stream),
        Ok(preview)
    );
    let fill_version = book.inventory_revision(id("1"));
    assert_ne!(fill_version, 0);
    // A full book still permits finalizing the known execution.
    let finalized = book
        .observe_change(id("1"), key(1), buy(), Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(finalized.before(), Some(Settlement::Provisional));
    assert_eq!(finalized.state(), Some(Settlement::Final));
    assert!(!finalized.is_new());
    assert!(!finalized.reversed());
    assert_eq!(
        finalized.ledger().available_shares().unwrap().micros(),
        4_900_000
    );
    assert_eq!(finalized.ledger().settled_cash().micros(), 7_970_000);
    for (reported, source, effect) in [
        (Settlement::Final, Evidence::Direct, Effect::Unchanged),
        (Settlement::Reversed, Evidence::Stream, Effect::IgnoredLate),
        (
            Settlement::Provisional,
            Evidence::Direct,
            Effect::IgnoredLate,
        ),
    ] {
        let late = book
            .observe_change(id("1"), key(1), buy(), reported, source)
            .unwrap();
        assert_eq!(book.inventory_revision(id("1")), fill_version);
        assert_eq!(late.before(), Some(Settlement::Final));
        assert_eq!(late.state(), Some(Settlement::Final));
        assert_eq!(late.effect(), effect);
        assert!(!late.is_new());
        assert!(!late.reversed());
        assert_eq!(late.ledger(), finalized.ledger());
    }
    assert_eq!(
        book.observe_change(
            id("1"),
            key(1),
            buy(),
            Settlement::Reversed,
            Evidence::Direct
        ),
        Err(PortfolioError::Settlement(
            SettlementError::ConflictingFinality
        ))
    );
    assert_eq!(book.ledger(id("1")).unwrap(), finalized.ledger());
    assert_eq!(
        book.trade(&key(1)).unwrap().trade().state(),
        Some(Settlement::Final)
    );
}

#[test]
fn reversal_is_an_edge_even_when_it_is_the_first_observation() {
    for first in [Settlement::Provisional, Settlement::Reversed] {
        let mut book = account(0, 1);
        let observed = book
            .observe_change(id("1"), key(1), buy(), first, Evidence::Direct)
            .unwrap();
        assert!(observed.is_new());
        assert_eq!(observed.reversed(), first == Settlement::Reversed);
        let original_version = book.inventory_revision(id("1"));
        let reversal = book
            .observe_change(
                id("1"),
                key(1),
                buy(),
                Settlement::Reversed,
                Evidence::Direct,
            )
            .unwrap();
        assert!(!reversal.is_new());
        assert_eq!(reversal.reversed(), first == Settlement::Provisional);
        assert_eq!(reversal.state(), Some(Settlement::Reversed));
        assert_eq!(
            reversal.ledger().available_cash().unwrap().micros(),
            10_000_000
        );
        assert_eq!(reversal.ledger().inventory().unwrap().micros(), 0);
        if first == Settlement::Provisional {
            assert_ne!(book.inventory_revision(id("1")), original_version);
            assert_ne!(book.inventory_revision(id("1")), 0);
        }
        assert_eq!(reversal.ledger().cash_fees().micros(), 0);
        assert_eq!(reversal.ledger().share_fees().micros(), 0);
        let duplicate = book
            .observe_change(
                id("1"),
                key(1),
                buy(),
                Settlement::Reversed,
                Evidence::Direct,
            )
            .unwrap();
        assert_eq!(duplicate.effect(), Effect::Unchanged);
        assert!(!duplicate.reversed());
        let late = book
            .observe_change(id("1"), key(1), buy(), Settlement::Final, Evidence::Stream)
            .unwrap();
        assert_eq!(late.state(), Some(Settlement::Reversed));
        assert_eq!(late.effect(), Effect::IgnoredLate);
        assert!(!late.reversed());
        assert_eq!(late.ledger(), reversal.ledger());
    }
}

#[test]
fn a_preview_cannot_overwrite_an_intervening_instruments_cash() {
    let mut book = account(0, 2);
    let stale = book
        .projected(id("1"), key(1), buy(), Settlement::Final, Evidence::Direct)
        .unwrap();
    book.observe_change(
        id("2"),
        key(2),
        buy(),
        Settlement::Provisional,
        Evidence::Direct,
    )
    .unwrap();
    let applied = book
        .observe_change(id("1"), key(1), buy(), Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(stale.ledger().cash().unwrap().micros(), 7_970_000);
    assert_eq!(applied.ledger().cash().unwrap().micros(), 5_940_000);
    let other = book.ledger(id("2")).unwrap();
    assert_eq!(other.cash(), applied.ledger().cash());
    assert_eq!(other.inventory().unwrap().micros(), 4_900_000);
    assert_eq!(other.available_shares().unwrap().micros(), 0);
    assert_eq!(
        applied.ledger().available_shares().unwrap().micros(),
        4_900_000
    );
    assert_eq!(
        book.projected(id("2"), key(1), buy(), Settlement::Final, Evidence::Direct),
        Err(PortfolioError::ChangedInstrument)
    );
    assert_eq!(book.ledger(id("2")).unwrap(), other);
    assert_eq!(book.ledger(id("1")).unwrap(), applied.ledger());
}

#[test]
fn arithmetic_failure_in_inventory_does_not_publish_cash_or_identity() {
    let mut book = account(i64::MAX, 1);
    let opening = book.ledger(id("1")).unwrap();
    let expected = Err(PortfolioError::Settlement(SettlementError::Amount(
        TypesError::Overflow,
    )));
    assert_eq!(
        book.projected(id("1"), key(1), buy(), Settlement::Final, Evidence::Direct),
        expected
    );
    assert_eq!(
        book.observe_change(id("1"), key(1), buy(), Settlement::Final, Evidence::Direct),
        expected
    );
    assert!(book.is_empty());
    assert_eq!(book.ledger(id("1")).unwrap(), opening);
    // The failed booking consumed no slot or binding. The other instrument can use it.
    book.observe_change(id("2"), key(1), buy(), Settlement::Final, Evidence::Direct)
        .unwrap();
    assert_eq!(book.len(), 1);
    assert_eq!(
        book.ledger(id("1")).unwrap().inventory().unwrap().micros(),
        i64::MAX
    );
    assert_eq!(
        book.ledger(id("2")).unwrap().cash().unwrap().micros(),
        7_970_000
    );
}
