//! Retired inventories cannot rebook cash or turn a cold lookup into capacity.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_ledger::{Evidence, Execution, ExecutionKey, PortfolioBook, PortfolioError, Settlement};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side};

fn token(n: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(n).unwrap()
}
fn key(n: u64) -> ExecutionKey {
    ExecutionKey::new(IntentId::new(n).unwrap(), b"receipt").unwrap()
}
fn fill(cash: i64) -> Execution {
    Execution::new(
        Side::Buy,
        Micros::new(cash),
        Qty::new(10).unwrap(),
        Micros::new(1),
        Micros::new(1),
    )
    .unwrap()
}
#[test]
fn retired_inventory_lease_is_closed_preserves_fees_and_never_rebooks_cash() {
    let a = token("1");
    let b = token("2");
    let mut book = PortfolioBook::new(
        Micros::new(1000),
        &[(a, Micros::new(0)), (b, Micros::new(0))],
        2,
        4,
    )
    .unwrap();
    book.observe(a, key(1), fill(20), Settlement::Final, Evidence::Direct)
        .unwrap();
    book.observe(
        b,
        key(2),
        fill(30),
        Settlement::Provisional,
        Evidence::Stream,
    )
    .unwrap();
    assert!(book.retire_empty(&[a]).is_err());
    book.convert_inventory(&[(a, Micros::new(9))], Micros::new(5))
        .unwrap();
    assert!(book.retire_empty(&[a]).is_err());
    book.retire_terminal(&key(1)).unwrap();
    let reference = book.clone();
    let cash = (
        book.cash().unwrap(),
        book.available_cash().unwrap(),
        book.cash_fees(),
    );
    assert_eq!(book.retire_empty(&[a]).unwrap(), vec![(a, Micros::new(1))]);
    assert!(book.ledger(a).is_err());
    book.register(token("3")).unwrap();
    book.attach_inventory(a, Micros::new(1)).unwrap();
    assert!(book.closed(a));
    assert_eq!(book.instruments().count(), 2);
    assert_eq!(book.ledger(a).unwrap(), reference.ledger(a).unwrap());
    assert_eq!(
        book.register(token("4")),
        Err(PortfolioError::HistoricalExecution)
    );
    assert_eq!(
        book.observe(a, key(3), fill(20), Settlement::Final, Evidence::Direct),
        Err(PortfolioError::ClosedInstrument)
    );
    assert!(book
        .observe(b, key(2), fill(30), Settlement::Final, Evidence::Direct)
        .is_err());
    assert!(book.retire_empty(&[b]).is_err());
    assert!(book.attach_inventory(token("4"), Micros::new(0)).is_err());
    book.attach_terminal(key(1), a, fill(20), Settlement::Final)
        .unwrap();
    for evidence in [Evidence::Direct, Evidence::Stream] {
        for status in [
            Settlement::Final,
            Settlement::Provisional,
            Settlement::Reversed,
        ] {
            let mut old = reference.clone();
            old.attach_terminal(key(1), a, fill(20), Settlement::Final)
                .unwrap();
            assert_eq!(
                book.observe(a, key(1), fill(20), status, evidence),
                old.observe(a, key(1), fill(20), status, evidence)
            );
            assert_eq!(book.ledger(a).unwrap(), old.ledger(a).unwrap());
            assert_eq!(
                (
                    book.cash().unwrap(),
                    book.available_cash().unwrap(),
                    book.cash_fees()
                ),
                cash
            );
        }
    }
    assert!(book
        .observe(a, key(1), fill(21), Settlement::Final, Evidence::Direct)
        .is_err());
    assert!(book.detach_inventory(a, Micros::new(1)).is_err());
    book.detach_terminal(&key(1)).unwrap();
    assert!(book.detach_inventory(a, Micros::new(0)).is_err());
    book.detach_inventory(a, Micros::new(1)).unwrap();
    assert!(book.ledger(a).is_err());
    assert_eq!(book.instruments().count(), 2);
    assert_eq!(
        (
            book.cash().unwrap(),
            book.available_cash().unwrap(),
            book.cash_fees()
        ),
        cash
    );
}
#[test]
fn empty_retirement_validates_whole_group_before_removing_any_asset() {
    let mut book = PortfolioBook::new(
        Micros::new(1000),
        &[(token("1"), Micros::new(0)), (token("2"), Micros::new(1))],
        2,
        2,
    )
    .unwrap();
    for ids in [
        vec![],
        vec![token("1"), token("1")],
        vec![token("1"), token("9")],
        vec![token("1"), token("2")],
    ] {
        assert!(book.retire_empty(&ids).is_err());
        assert_eq!(book.instruments().count(), 2);
        assert_eq!(book.cash().unwrap().micros(), 1000);
    }
    // The owner supplies post-resolution authority for a leg never purchased.
    assert_eq!(
        book.retire_empty(&[token("1")]).unwrap(),
        vec![(token("1"), Micros::new(0))]
    );
    book.register(token("3")).unwrap();
    assert_eq!(book.instruments().count(), 2);
}
