//! Explicit-time outage, mismatch, provenance and conservative-budget cases.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use super::*;

const MONEY: Amounts = Amounts {
    cash: 10_000_000,
    shares: 5_000_000,
};
fn reading(now: u64, height: u64, balances: Amounts) -> Reading {
    Reading {
        height,
        hash: [1; 32],
        block_time: now,
        observed_at: now,
        balances,
    }
}
fn healthy() -> State {
    let mut s = State::new(1_000);
    s.observe(1_000, Ok(reading(1_000, 10, MONEY)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Held);
    s.observe(1_001, Ok(reading(1_001, 11, MONEY)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Open);
    s
}
#[test]
fn outage_119_121_601_and_operator_resume() {
    let mut s = healthy();
    s.observe(1_120, Err(Fault::Unavailable), None);
    assert_eq!(s.gate(), Gate::Open);
    assert_eq!(s.snapshot().last.unwrap().observed_at, 1_001);
    s.observe(1_122, Err(Fault::Unavailable), None);
    assert_eq!(s.gate(), Gate::Held);
    s.observe(1_602, Ok(reading(1_602, 12, MONEY)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Paused);
    assert!(!s.resume(1_602));
    s.observe(1_603, Ok(reading(1_603, 13, MONEY)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Paused);
    assert!(s.resume(1_603));
    assert_eq!(s.gate(), Gate::Open);
}
#[test]
fn failure_breaks_recovery_and_stale_sample_cannot_qualify() {
    let mut s = healthy();
    s.tick(1_122);
    s.observe(1_122, Ok(reading(1_122, 12, MONEY)), Some(MONEY));
    s.observe(1_123, Err(Fault::Unavailable), None);
    s.observe(1_124, Ok(reading(1_124, 13, MONEY)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Held);
    let mut r = reading(1_125, 14, MONEY);
    r.block_time = 1_000;
    s.observe(1_125, Ok(r), Some(MONEY));
    assert_eq!(s.snapshot().fault, Some(Fault::Stale));
    assert_eq!(s.snapshot().healthy_reads, 0);
}
#[test]
fn mismatch_holds_on_second_and_needs_two_clean_readings() {
    let mut s = healthy();
    let lower = Amounts {
        cash: 9_000_000,
        ..MONEY
    };
    s.observe(1_002, Ok(reading(1_002, 12, lower)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Open);
    assert_eq!(
        s.available(MONEY, Amounts::default()).unwrap().cash,
        lower.cash
    );
    s.observe(1_003, Ok(reading(1_003, 13, lower)), Some(MONEY));
    assert_eq!(s.gate(), Gate::Held);
    for now in [1_004, 1_005] {
        s.observe(now, Ok(reading(now, now, MONEY)), Some(MONEY));
    }
    assert_eq!(s.gate(), Gate::Open);
}
#[test]
fn identity_height_units_and_clock_fail_closed() {
    for (r, fault) in [
        (reading(1_002, 9, MONEY), Fault::Stale),
        (
            Reading {
                hash: [2; 32],
                block_time: 1_001,
                ..reading(1_002, 11, MONEY)
            },
            Fault::Disagree,
        ),
        (
            reading(
                1_002,
                12,
                Amounts {
                    cash: 10_000_000_000_000,
                    ..MONEY
                },
            ),
            Fault::Implausible,
        ),
    ] {
        let mut s = healthy();
        s.observe(1_002, Ok(r), Some(MONEY));
        assert_eq!(s.snapshot().fault, Some(fault));
        assert_eq!(s.snapshot().last.unwrap().height, 11);
    }
    let mut s = healthy();
    assert!(!s.tick(999));
    assert_eq!(s.gate(), Gate::Paused);
    assert_eq!(s.snapshot().as_of, 1_001);
}
#[test]
fn unanchored_ledger_holds_immediately_and_debits_cap_funds() {
    let mut s = healthy();
    assert_eq!(
        s.available(
            MONEY,
            Amounts {
                cash: 3_000_000,
                shares: 9_000_000
            }
        ),
        Some(Amounts {
            cash: 7_000_000,
            shares: 0
        })
    );
    s.observe(1_002, Ok(reading(1_002, 12, MONEY)), None);
    assert_eq!(s.gate(), Gate::Held);
    assert_eq!(s.snapshot().fault, Some(Fault::Unanchored));
}
#[test]
fn explained_large_move_and_integer_extremes() {
    let mut s = healthy();
    let moved = Amounts {
        cash: 0,
        shares: i64::MAX,
    };
    s.observe(1_002, Ok(reading(1_002, 12, moved)), Some(moved));
    assert_eq!(s.snapshot().fault, None);
    assert_eq!(s.available(moved, Amounts::default()), Some(moved));
}
