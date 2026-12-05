//! Exercise the binding IOC and control rules through Pack. Receipt-time
//! fixtures verify delayed execution and isolated account state. Rejected:
//! inferring fills from trigger prints.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod support;
use pm_strategy::{
    account::{RecordKind, Status},
    *,
};
use support::*;

struct Signal(GateMode, u32);
impl Strategy for Signal {
    fn id(&self) -> StrategyId {
        StrategyId("test")
    }
    fn spec(&self) -> &StrategySpec {
        static ENFORCE: StrategySpec =
            StrategySpec::new(Tier::Paper, Style::Take, GateMode::Enforce, &[Asset::Btc]);
        static REPORT: StrategySpec = StrategySpec::new(
            Tier::Control,
            Style::Take,
            GateMode::ReportOnly,
            &[Asset::Btc],
        );
        match self.0 {
            GateMode::Enforce => &ENFORCE,
            GateMode::ReportOnly => &REPORT,
        }
    }
    fn on_trade(&mut self, _: &Ctx, p: &Print) -> Option<Intent> {
        Some(Intent::Take {
            token: p.token,
            p_model_ppm: Some(self.1),
        })
    }
}

fn signal() -> Box<dyn Strategy> {
    Box::new(Signal(GateMode::Enforce, 700_000))
}
fn setup(p: &mut Pack) {
    open(p, 0, W, UP, DOWN);
    both(p, 0, 4800, 5000, 100);
}
fn trigger(p: &mut Pack, at: u64) -> Batch {
    print(p, at, UP, TakerSide::Buy, 5000, 20)
}

#[test]
fn solves_tick_grid_mid_gate_and_rejects_impossible_ask() {
    let x = fee::max_ask(700_000, 590_000, 10_000, 100).unwrap();
    assert!(fee::mid_edge(700_000, 590_000, 10_000, x * 100).unwrap() >= fee::GATE_PPM);
    assert!(fee::mid_edge(700_000, 590_000, 10_000, (x + 100) * 100).unwrap() < fee::GATE_PPM);
    let mut p = strategy(signal());
    setup(&mut p);
    both(&mut p, 100, 5800, 6000, 100);
    let batch = trigger(&mut p, 125);
    assert!(records(&batch).any(|r| matches!(r, RecordKind::GateReject(_))));
    let evidence = records(&batch)
        .find_map(|r| match r {
            RecordKind::Decision { evidence, .. } => Some(evidence),
            _ => None,
        })
        .unwrap();
    assert_eq!(evidence.order.pm_ppm, Some(590_000));
    assert_eq!(evidence.order.a_max_pips, Some(x));
    assert_eq!(evidence.order.order_limit_pips, None);
}

#[test]
fn rejects_when_only_the_paid_anchor_would_admit() {
    let mut p = strategy(Box::new(Signal(GateMode::Enforce, 720_000)));
    setup(&mut p);
    both(&mut p, 100, 5900, 6100, 100);
    let batch = trigger(&mut p, 125);
    let order = records(&batch)
        .find_map(|r| match r {
            RecordKind::Decision { evidence, .. } => Some(&evidence.order),
            _ => None,
        })
        .unwrap();
    assert_eq!(order.pm_ppm, Some(600_000));
    assert_eq!(order.e_mid_ppm, Some(47_621));
    assert_eq!(order.e_paid_ppm, Some(52_621));
    assert_eq!(order.order_limit_pips, None);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::GateReject(failure)
            if failure.price_pips == 6100 && failure.edge_ppm == Some(47_621)
    )));
}

#[test]
fn admits_on_the_mid_gate_and_records_both_edges() {
    let mut p = strategy(signal());
    setup(&mut p);
    both(&mut p, 100, 5600, 5800, 100);
    let batch = trigger(&mut p, 125);
    let order = records(&batch)
        .find_map(|r| match r {
            RecordKind::Decision { evidence, .. } => Some(&evidence.order),
            _ => None,
        })
        .unwrap();
    assert_eq!(order.pm_ppm, Some(570_000));
    assert_eq!(order.e_mid_ppm, Some(52_564));
    assert_eq!(order.e_paid_ppm, Some(57_564));
    assert_eq!(order.order_limit_pips, Some(5800));
    assert!(!records(&batch).any(|r| matches!(r, RecordKind::GateReject(_))));
}

#[test]
fn fills_full_depth_from_last_book_at_ready_with_limit_and_partial() {
    let mut p = strategy(signal());
    setup(&mut p);
    let decision = trigger(&mut p, 100);
    let evidence = records(&decision)
        .find_map(|r| match r {
            RecordKind::Decision { evidence, .. } => Some(evidence),
            _ => None,
        })
        .unwrap();
    assert_eq!(evidence.order.order_limit_pips, Some(5200));
    assert_eq!(evidence.order.shares_target_micros, Some(191_000_000));
    book(&mut p, 900, UP, &[(4800, 10)], &[(4900, 15)]);
    book(
        &mut p,
        1100,
        UP,
        &[(4000, 10)],
        &[(5000, 20), (5200, 13), (5300, 99)],
    );
    let batch = book(&mut p, 1101, UP, &[(4700, 10)], &[(4900, 2)]);
    assert!(fills(&batch).all(|f| f.edge_ppm == Some(84_621)));
    let levels: Vec<_> = fills(&batch)
        .map(|f| (f.price_pips, f.shares_micros, f.gate_pass))
        .collect();
    assert_eq!(levels, [(5000, 20_000_000, true), (5200, 13_000_000, true)]);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::Fill {
            decision_at_ms: 100,
            fill_at_ms: 1100,
            avg_price_ppm: Some(507_878),
            shares_filled_micros: 33_000_000,
            ..
        }
    )));
}

#[test]
fn three_attempts_and_minimum_size() {
    let mut p = strategy(signal());
    setup(&mut p);
    for second in 0..3 {
        let now = second * 1200;
        both(&mut p, now, 4800, 5000, 4);
        trigger(&mut p, now + 10);
        both(&mut p, now + 1010, 4800, 5000, 4);
        let batch = tick(&mut p, now + 1010);
        assert!(records(&batch).any(|r| matches!(r, RecordKind::MinSize)));
        assert_eq!(fills(&batch).count(), 0);
    }
    both(&mut p, 3600, 4800, 5000, 100);
    assert!(trigger(&mut p, 3610).is_empty());
    assert!(state(&p).positions().is_empty());
}

#[test]
fn full_depth_beyond_top_ten_stays_executable() {
    let mut p = strategy(signal());
    setup(&mut p);
    trigger(&mut p, 100);
    let asks: Vec<_> = (4990..=5001).map(|price| (price, 1)).collect();
    book(&mut p, 1100, UP, &[(4800, 10)], &asks);
    let batch = tick(&mut p, 1100);
    assert_eq!(fills(&batch).count(), 12);
}

#[test]
fn default_and_sensitivity_accounts_are_isolated() {
    let flags = ShadowFlags {
        l500: true,
        l2000: true,
        depth50: true,
        ..ShadowFlags::default()
    };
    let mut p =
        Pack::with_shadows(vec![(signal, account(StrategyId("test"), None))], flags, 4).unwrap();
    let mut primary = strategy(signal());
    for p in [&mut p, &mut primary] {
        setup(p);
        trigger(p, 100);
    }
    for p in [&mut p, &mut primary] {
        both(p, 600, 4800, 4900, 80);
    }
    let short = tick(&mut p, 600);
    assert!(records(&short).any(|r| matches!(
        r,
        RecordKind::Fill {
            fill_at_ms: 600,
            ..
        }
    )));
    assert_eq!(short.first().unwrap().1.variant, AccountVariant::L500);
    for p in [&mut p, &mut primary] {
        both(p, 1100, 4900, 5100, 60);
    }
    let normal = tick(&mut primary, 1100);
    let cohort = tick(&mut p, 1100);
    assert_eq!(
        cohort
            .iter()
            .filter(|(_, r)| r.variant == AccountVariant::Primary)
            .cloned()
            .collect::<Vec<_>>(),
        normal
    );
    assert_eq!(
        cohort.iter().find_map(|(_, r)| match (&r.kind, r.variant) {
            (
                RecordKind::Fill {
                    shares_filled_micros,
                    ..
                },
                AccountVariant::Depth50,
            ) => Some(*shares_filled_micros),
            _ => None,
        }),
        Some(30_000_000)
    );
    both(&mut p, 2100, 4900, 5200, 35);
    let long = tick(&mut p, 2100);
    assert_eq!(long.first().unwrap().1.variant, AccountVariant::L2000);
    assert_eq!(fills(&long).next().unwrap().price_pips, 5200);
    assert!(
        Pack::with_shadows(vec![(signal, account(StrategyId("test"), None))], flags, 3).is_none()
    );
}

#[test]
fn registration_refuses_once_and_marks_pre_registration_uncounted() {
    let mut a = account(StrategyId("test"), None);
    a.registered = Some(Registration {
        registered_at_ms: 1000,
        ..REG
    });
    let mut p = Pack::new(vec![(signal(), a)]).unwrap();
    setup(&mut p);
    let batch = trigger(&mut p, 100);
    assert!(records(&batch).any(|r| matches!(r, RecordKind::RegistryRefuse)));
    assert!(records(&batch)
        .any(|r| matches!(r, RecordKind::Decision { evidence, .. } if !evidence.counted)));
    assert!(trigger(&mut p, 200).is_empty());
    let batch = trigger(&mut p, 1000);
    assert!(records(&batch)
        .any(|r| matches!(r, RecordKind::Decision { evidence, .. } if evidence.counted)));
    p.set_registration(StrategyId("test"), None);
    assert_eq!(fills(&tick(&mut p, 2000)).count(), 0);
}

#[test]
fn book_gap_and_verification_gate_entries() {
    let mut p = strategy(signal());
    setup(&mut p);
    // Continuous spot keeps the independent spot kill clear.
    for s in 0..=4 {
        spot(&mut p, s, Asset::Btc, 100_000_000);
    }
    assert!(trigger(&mut p, 4000).is_empty());
    for token in [UP, DOWN] {
        p.apply(Event::BookVerified { token, at_ms: 4100 });
    }
    assert!(records(&trigger(&mut p, 4200)).any(|r| matches!(r, RecordKind::Decision { .. })));
    p.apply(Event::FeedGap {
        at_ms: 4300,
        gap: Gap::Token(DOWN),
    });
    assert!(trigger(&mut p, 4400).is_empty());
    assert_eq!(fills(&tick(&mut p, 5200)).count(), 0);
}

#[test]
fn mismatch_blocks_entire_market_class() {
    let mut p = strategy(signal());
    setup(&mut p);
    let mismatch = fee(
        &mut p,
        100,
        W,
        FeeSchedule {
            taker_only: false,
            ..FEE
        },
    );
    assert!(records(&mismatch).any(|r| matches!(r, RecordKind::FeeMismatch { .. })));
    assert!(trigger(&mut p, 200).is_empty());
    let next = WindowId { t0_s: 300, ..W };
    open(&mut p, 250, next, OutcomeId(3), OutcomeId(4));
    book(&mut p, 250, OutcomeId(3), &[(4800, 30)], &[(5000, 30)]);
    book(&mut p, 250, OutcomeId(4), &[(4900, 30)], &[(5100, 30)]);
    assert!(print(&mut p, 300, OutcomeId(3), TakerSide::Buy, 5000, 20).is_empty());
}

#[test]
fn s002_stale_and_atomic_lock() {
    let mut p = pack("S002");
    open(&mut p, 14_000, W, UP, DOWN);
    book(&mut p, 14_000, DOWN, &[(4100, 50)], &[(4400, 50)]);
    book(&mut p, 16_000, UP, &[(4100, 50)], &[(4400, 50)]);
    assert!(records(&tick(&mut p, 16_000)).any(|r| matches!(r, RecordKind::StaleLeg)));
    book(&mut p, 17_000, DOWN, &[(4100, 50)], &[(4400, 4)]);
    book(&mut p, 17_000, UP, &[(4100, 50)], &[(4400, 50)]);
    tick(&mut p, 17_000);
    book(&mut p, 18_000, DOWN, &[(4100, 50)], &[(4400, 4)]);
    book(&mut p, 18_000, UP, &[(4100, 50)], &[(4400, 50)]);
    let batch = tick(&mut p, 18_000);
    assert!(records(&batch).any(|r| matches!(r, RecordKind::MinSize)));
    book(&mut p, 19_000, DOWN, &[(4100, 50)], &[(4400, 25)]);
    book(&mut p, 19_000, UP, &[(4100, 50)], &[(4400, 50)]);
    let batch = tick(&mut p, 19_000);
    assert_eq!(
        fills(&batch).map(|f| f.shares_micros).collect::<Vec<_>>(),
        [25_000_000; 2]
    );
    let settled = p.apply(Event::WindowResolved {
        at_ms: 310_000,
        window: W,
        up_won: false,
    });
    assert!(records(&settled).any(|r| matches!(
        r,
        RecordKind::Settle {
            payoff_micros: 25_000_000,
            ..
        }
    )));
}

#[test]
fn s018_wallet_absence_and_exact_replay_delay() {
    let mut p = pack("S018");
    setup(&mut p);
    assert!(records(&trigger(&mut p, 100)).any(|r| matches!(r, RecordKind::WalletFeedMissing)));
    assert!(state(&p).counters().wallet_feed_missing);
    p.apply(Event::Print(Print {
        token: UP,
        at_ms: 125,
        side: TakerSide::Buy,
        price_pips: 5000,
        size_micros: 10_000_000,
        wallet_tag: Some(WalletTag::Fvm),
    }));
    let decision = tick(&mut p, 1125);
    both(&mut p, 2125, 4800, 5000, 100);
    let batch = tick(&mut p, 2125);
    assert!(records(&decision)
        .any(|r| matches!(r, RecordKind::Decision { evidence, .. } if evidence.ts_rx_ms == 1125)));
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::Fill {
            fill_at_ms: 2125,
            ..
        }
    )));
}

#[test]
fn s034_caps_late_entries_and_s035_cannot_fill() {
    let mut p = pack("S034");
    open(&mut p, 290_000, W, UP, DOWN);
    for second in 290..=300 {
        spot(&mut p, second, Asset::Btc, 100_000_000);
    }
    both(&mut p, 300_000, 100, 300, 50);
    print(&mut p, 300_000, UP, TakerSide::Sell, 300, 50);
    book(&mut p, 301_000, UP, &[(100, 30)], &[(300, 20), (400, 80)]);
    assert_eq!(
        fills(&tick(&mut p, 301_000))
            .map(|f| f.price_pips)
            .collect::<Vec<_>>(),
        [300]
    );
    let mut p = pack("S035");
    open(&mut p, 269_000, W, UP, DOWN);
    both(&mut p, 270_000, 8900, 9000, 50);
    let batch = print(&mut p, 270_000, UP, TakerSide::Buy, 9000, 50);
    assert!(records(&batch).any(|r| matches!(r, RecordKind::GateReject(_))));
    assert_eq!(fills(&tick(&mut p, 271_000)).count(), 0);
}

#[test]
fn recovery_preserves_paid_fees_and_settlement() {
    let mut p = strategy(signal());
    setup(&mut p);
    trigger(&mut p, 100);
    both(&mut p, 1100, 4800, 5000, 100);
    let mut journal = tick(&mut p, 1100);
    journal.extend(p.apply(Event::WindowResolved {
        at_ms: 301_000,
        window: W,
        up_won: true,
    }));
    let mut recovered = account(StrategyId("test"), Some(risk()));
    for (_, record) in &journal {
        recovered.recover(record).unwrap();
    }
    assert_eq!(recovered.cash_micros(), state(&p).cash_micros());
    assert_eq!(recovered.net_pnl_micros(), state(&p).net_pnl_micros());
    assert_eq!(recovered.status(), Status::Running);
}

#[test]
fn recovery_keeps_ioc_attempt_cap_without_restoring_pending_orders() {
    let mut p = strategy(signal());
    setup(&mut p);
    let mut decisions = Vec::new();
    for second in 0..3 {
        let now = second * 1200;
        both(&mut p, now, 4800, 5000, 4);
        decisions.extend(trigger(&mut p, now + 10));
        both(&mut p, now + 1010, 4800, 5000, 4);
        tick(&mut p, now + 1010);
    }
    let mut recovered = account(StrategyId("test"), None);
    for (_, decision) in &decisions {
        recovered.recover(decision).unwrap();
    }
    let mut p = Pack::new(vec![(signal(), recovered)]).unwrap();
    setup(&mut p);
    both(&mut p, 4000, 4800, 5000, 40);
    assert!(trigger(&mut p, 4010).is_empty());
    assert_eq!(fills(&tick(&mut p, 5010)).count(), 0);
}

#[test]
fn taker_latencies_use_fresh_snapshot_at_ready_without_rounding_down() {
    for latency in [500, 1000, 2000] {
        let mut a = Account::new(StrategyId("test"), CASH, latency, None).unwrap();
        a.registered = Some(REG);
        a.expect_fee(Asset::Btc, 300, FEE);
        let mut p = Pack::new(vec![(signal(), a)]).unwrap();
        setup(&mut p);
        let decision = 375;
        trigger(&mut p, decision);
        let ready = decision + latency;
        both(&mut p, ready - 1, 4800, 4900, 100);
        assert_eq!(fills(&tick(&mut p, ready - 1)).count(), 0);
        let filled = tick(&mut p, ready);
        assert_eq!(fills(&filled).next().unwrap().price_pips, 4900);
        assert!(records(&filled).any(|r| matches!(r,
            RecordKind::Fill { decision_at_ms, fill_at_ms, .. }
                if *decision_at_ms == decision && *fill_at_ms == ready
        )));
    }
}
