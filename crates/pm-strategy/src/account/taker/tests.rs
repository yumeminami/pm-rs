//! Inject execution faults below the decider and verify fail-closed account
//! behavior. Rejected: bypassing the actual execution invariant check.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::unwrap_used)]
use super::*;
use crate::{
    account::{RiskCard, Status},
    book::Level,
};
use pm_types::Price;

const UP: OutcomeId = OutcomeId(1);
const DOWN: OutcomeId = OutcomeId(2);
const W: WindowId = WindowId {
    asset: Asset::Btc,
    t0_s: 0,
    len_s: 300,
};

#[test]
fn late_snapshot_cannot_fill_at_ready() {
    let mut ctx = Ctx::default();
    let window = Window {
        id: W,
        len_s: 300,
        up: UP,
        down: DOWN,
        fee_rate_ppm: 10_000,
        tick_pips: 100,
        min_size_micros: 5_000_000,
        k_micros: None,
    };
    assert!(ctx.apply(&Event::WindowOpen { at_ms: 0, window }));
    let book = Book::new(
        Vec::new(),
        alloc::vec![Level {
            price: Price::new(5000),
            size_micros: 5_000_000
        }],
    )
    .unwrap();
    assert!(ctx.apply(&Event::Book {
        at_ms: 1001,
        token: UP,
        book,
        fresh: true
    }));
    assert!(ctx.book_fresh(UP));
    let mut account = Account::new(StrategyId("test"), 100_000_000, 1000, None).unwrap();
    account.pending.insert(
        W,
        Pending {
            first: Leg::new(UP, 5100),
            second: None,
            ready: 1000,
            check_at: 1000,
            expires: 4000,
            rate: 10_000,
            target_shares: 5_000_000,
            model: None,
            decision_mid: None,
            gate: GateMode::ReportOnly,
        },
    );
    let mut records = Vec::new();
    account.execute_due(&ctx, &mut records).unwrap();
    assert!(records.is_empty());
    assert!(ctx.apply(&Event::Tick { at_ms: 4000 }));
    account.execute_due(&ctx, &mut records).unwrap();
    assert!(matches!(
        records.as_slice(),
        [Record {
            kind: RecordKind::NoFill {
                reason: "no_snapshot"
            },
            ..
        }]
    ));
}

#[test]
fn realised_vwap_edge_violation_halts_execution_and_keeps_cash_intact() {
    let ctx = Ctx::default();
    let mut a = Account::new(StrategyId("test"), 100_000_000, 1000, None).unwrap();
    let window = Window {
        id: W,
        len_s: 300,
        up: UP,
        down: DOWN,
        fee_rate_ppm: 10_000,
        tick_pips: 100,
        min_size_micros: 5_000_000,
        k_micros: None,
    };
    let pending = Pending {
        first: Leg {
            token: UP,
            cap: 7000,
            snapshot: Book::new(
                Vec::new(),
                alloc::vec![
                    Level {
                        price: Price::new(6900),
                        size_micros: 5_000_000,
                    },
                    Level {
                        price: Price::new(7000),
                        size_micros: 5_000_000,
                    },
                ],
            ),
        },
        second: None,
        ready: 1000,
        check_at: 1000,
        expires: 4000,
        rate: 10_000,
        target_shares: 10_000_000,
        model: Some(750_000),
        decision_mid: Some(735_000),
        gate: GateMode::Enforce,
    };
    let mut records = Vec::new();
    a.execute(&ctx, window, &pending, &mut records).unwrap();
    assert_eq!(a.status(), Status::InvalidBug);
    assert_eq!(a.cash_micros(), 100_000_000);
    assert!(a.positions().is_empty());
    assert!(records.iter().any(|r| matches!(
        r.kind,
        RecordKind::ExecutionViolation {
            realised_edge_ppm: Some(45_380),
            ..
        }
    )));
}

#[test]
fn drawdown_restores_strictly_below_half_and_stop_is_permanent() {
    let ctx = Ctx::default();
    let card = RiskCard {
        dd_exempt: false,
        paper_stop_ppm: None,
        dd_throttle_ppm: 120_000,
        throttle_size_multiplier_ppm: 500_000,
        dd_stop_ppm: 250_000,
    };
    let mut a = Account::new(StrategyId("test"), 100_000_000, 1000, Some(card)).unwrap();
    let mut out = Vec::new();
    let settle = |a: &mut Account, price, shares, won| {
        let level = fill::make_fill(UP, price, shares, 0, None, true).unwrap();
        let mut records = Vec::new();
        a.emit(
            &ctx,
            &mut records,
            Some(W),
            RecordKind::Fill {
                up: UP,
                down: DOWN,
                lock: false,
                maker: false,
                levels: alloc::vec![level],
                decision_at_ms: 0,
                fill_at_ms: 0,
                avg_price_ppm: None,
                fee_micros: 0,
                shares_filled_micros: shares,
            },
        )
        .unwrap();
        a.settle(&ctx, W, won, &mut records).unwrap();
        records
    };
    out.extend(settle(&mut a, 5000, 24_000_000, false));
    assert_eq!(a.status(), Status::Throttled);
    assert_eq!(a.budget(), Some(440_000));
    out.extend(settle(&mut a, 5000, 12_000_000, true));
    assert_eq!(a.status(), Status::Throttled);
    out.extend(settle(&mut a, 5000, 2_000_000, true));
    assert_eq!(a.status(), Status::Running);
    out.extend(settle(&mut a, 5000, 40_000_000, false));
    assert_eq!(a.status(), Status::Stopped { reason: "drawdown" });
    out.extend(settle(&mut a, 5000, 44_000_000, true));
    assert_eq!(a.status(), Status::Stopped { reason: "drawdown" });
    let mut recovered = Account::new(a.id(), 100_000_000, 1000, Some(card)).unwrap();
    for record in &out {
        recovered.recover(record).unwrap();
    }
    assert_eq!(recovered.status(), a.status());
    assert_eq!(recovered.cash_micros(), a.cash_micros());
}

#[test]
fn exempt_controls_only_pause_with_a_paper_stop() {
    let ctx = Ctx::default();
    for paper_stop_ppm in [None, Some(250_000)] {
        let card = RiskCard {
            dd_exempt: true,
            paper_stop_ppm,
            dd_throttle_ppm: 120_000,
            throttle_size_multiplier_ppm: 500_000,
            dd_stop_ppm: 250_000,
        };
        let mut account = Account::new(StrategyId("S019"), 100_000_000, 1000, Some(card)).unwrap();
        assert_eq!(account.risk_status(120_000), Status::Running);
        let mut records = Vec::new();
        let level = fill::make_fill(UP, 5000, 50_000_000, 0, None, true).unwrap();
        account
            .emit(
                &ctx,
                &mut records,
                Some(W),
                RecordKind::Fill {
                    up: UP,
                    down: DOWN,
                    lock: false,
                    maker: true,
                    levels: alloc::vec![level],
                    decision_at_ms: 0,
                    fill_at_ms: 0,
                    avg_price_ppm: None,
                    fee_micros: 0,
                    shares_filled_micros: 50_000_000,
                },
            )
            .unwrap();
        account.settle(&ctx, W, false, &mut records).unwrap();
        assert_eq!(account.max_drawdown_ppm(), 250_000);
        let pause = paper_stop_ppm.is_some();
        assert_eq!(account.status().entries_halted(), pause);
        assert_eq!(
            account.status(),
            if pause {
                Status::PaperPaused
            } else {
                Status::Running
            }
        );
        assert_eq!(
            records.iter().any(|r| matches!(
                r.kind,
                RecordKind::Status {
                    status: Status::PaperPaused,
                    reason: "paper_stop"
                }
            )),
            pause
        );
        let mut recovered = Account::new(account.id(), 100_000_000, 1000, Some(card)).unwrap();
        for record in &records {
            recovered.recover(record).unwrap();
        }
        assert_eq!(recovered.status(), account.status());
        assert_eq!(recovered.risk_status(0), account.status());
    }
}
