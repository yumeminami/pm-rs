//! Replay M1 venue evidence through Pack. Explicit book and print times
//! distinguish execution from cancels and same-timestamp ambiguity.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod support;
use pm_strategy::{account::RecordKind, *};
use support::*;

struct Quote;
impl Strategy for Quote {
    fn id(&self) -> StrategyId {
        StrategyId("maker-test")
    }
    fn spec(&self) -> &StrategySpec {
        static SPEC: StrategySpec = StrategySpec::new(
            Tier::Control,
            Style::Maker,
            GateMode::ReportOnly,
            &[Asset::Btc],
        );
        &SPEC
    }
    fn on_tick(&mut self, _: &Ctx, _: WindowId) -> Option<Intent> {
        Some(Intent::Quote {
            token: UP,
            price_pips: 5000,
        })
    }
    fn on_trade(&mut self, _: &Ctx, p: &Print) -> Option<Intent> {
        (p.price_pips == 6000).then_some(Intent::CancelQuote { token: UP })
    }
}
fn signal() -> Box<dyn Strategy> {
    Box::new(Quote)
}
fn market(p: &mut Pack, own: i64, comp: i64) {
    open(p, 10_000, W, UP, DOWN);
    uplvl(p, 10_000, own);
    book(p, 10_000, DOWN, &[(4700, 20)], &[(5000, comp)]);
}
fn live(own: i64, comp: i64) -> Pack {
    let mut p = strategy(signal());
    market(&mut p, own, comp);
    tick(&mut p, 10_000);
    p
}
fn uplvl(p: &mut Pack, at: u64, size: i64) -> Batch {
    let mut bids = Vec::new();
    if size > 0 {
        bids.push((5000, size));
    }
    bids.push((4900, 100));
    book(p, at, UP, &bids, &[(5200, 50)])
}
fn sell(p: &mut Pack, at: u64, price: u32, size: i64) -> Batch {
    print(p, at, UP, TakerSide::Sell, price, size)
}
fn cancel(p: &mut Pack, at: u64) -> Batch {
    sell(p, at, 6000, 1)
}
fn elapsed_fill(batch: &Batch) -> i64 {
    fills(batch).fold(0, |sum, f| sum + f.shares_micros)
}

#[test]
fn sell_with_no_resting_order_or_before_visibility_never_fills() {
    let mut p = strategy(signal());
    market(&mut p, 5, 5);
    sell(&mut p, 10_010, 5000, 40);
    assert_eq!(elapsed_fill(&uplvl(&mut p, 10_020, 0)), 0);
    tick(&mut p, 10_020);
    let mut p = live(5, 5);
    sell(&mut p, 10_990, 5000, 40);
    assert_eq!(elapsed_fill(&uplvl(&mut p, 11_020, 0)), 0);
    assert_eq!(elapsed_fill(&tick(&mut p, 11_300)), 0);
}

#[test]
fn unconfirmed_and_same_ms_sells_never_fill() {
    let mut p = live(6, 5);
    sell(&mut p, 11_020, 5000, 20);
    assert_eq!(elapsed_fill(&tick(&mut p, 11_271)), 0);
    sell(&mut p, 11_300, 5000, 20);
    assert_eq!(elapsed_fill(&uplvl(&mut p, 11_300, 0)), 0);
    assert_eq!(elapsed_fill(&tick(&mut p, 11_551)), 0);
    assert!(state(&p).positions().is_empty());
}

#[test]
fn complement_confirmation_advances_and_cancels_alone_do_not() {
    let mut p = live(20, 25);
    let batch = tick(&mut p, 11_000);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::QuoteVisible {
            ahead_micros: 25_000_000,
            ..
        }
    )));
    let cancel_only = uplvl(&mut p, 11_020, 10);
    assert!(!records(&cancel_only).any(|r| matches!(r, RecordKind::QueueAdvance { .. })));
    print(&mut p, 11_300, DOWN, TakerSide::Buy, 5000, 10);
    let batch = uplvl(&mut p, 11_550, 5);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::QueueAdvance {
            ahead_micros: 15_000_000,
            ..
        }
    )));
    assert_eq!(elapsed_fill(&batch), 0);
}

#[test]
fn preceding_drop_confirms_print_once_and_only_excess_fills() {
    let mut p = live(9, 10);
    tick(&mut p, 11_000);
    uplvl(&mut p, 11_010, 0);
    let result = sell(&mut p, 11_260, 5000, 17);
    assert_eq!(elapsed_fill(&result), 7_000_000);
    assert_eq!(elapsed_fill(&sell(&mut p, 11_261, 5000, 17)), 0);
    assert_eq!(elapsed_fill(&tick(&mut p, 11_512)), 0);
}

#[test]
fn confirmed_through_price_fills_remainder_and_handles_dust() {
    let mut p = live(5, 5);
    sell(&mut p, 11_010, 4900, 1);
    let batch = uplvl(&mut p, 11_020, 0);
    assert_eq!(elapsed_fill(&batch), 20_000_000);
    assert!(records(&batch).any(|r| matches!(r, RecordKind::QuoteCancel { reason: "dust", .. })));
}

#[test]
fn partial_leaving_fewer_than_five_shares_cancels_dust() {
    let mut p = live(5, 5);
    sell(&mut p, 11_010, 5000, 21);
    let batch = uplvl(&mut p, 11_020, 0);
    assert_eq!(elapsed_fill(&batch), 16_000_000);
    assert!(records(&batch).any(|r| matches!(r, RecordKind::QuoteCancel { reason: "dust", .. })));
}

#[test]
fn cancel_in_flight_fills_and_cancel_effective_blocks() {
    let mut p = live(15, 15);
    cancel(&mut p, 11_050);
    sell(&mut p, 12_000, 5000, 20);
    let batch = uplvl(&mut p, 12_025, 0);
    assert_eq!(elapsed_fill(&batch), 5_000_000);
    uplvl(&mut p, 12_040, 20);
    sell(&mut p, 12_050, 4900, 10);
    assert_eq!(elapsed_fill(&uplvl(&mut p, 12_051, 0)), 0);
    assert_eq!(state(&p).positions().get(&W).unwrap().up_shares, 5_000_000);
}

#[test]
fn post_only_rejects_cross_and_live_queue_uses_updated_complement() {
    let mut p = strategy(signal());
    market(&mut p, 10, 20);
    book(&mut p, 10_000, UP, &[(4900, 10)], &[(5000, 10)]);
    let rejected = tick(&mut p, 10_000);
    assert!(records(&rejected).any(|r| matches!(r, RecordKind::PostOnlyReject { .. })));
    let mut p = live(3, 20);
    uplvl(&mut p, 10_950, 0);
    book(&mut p, 10_960, DOWN, &[(4700, 20)], &[(5000, 33)]);
    let output = tick(&mut p, 11_000);
    assert!(records(&output).any(|r| matches!(
        r,
        RecordKind::QuoteVisible {
            ahead_micros: 33_000_000,
            ..
        }
    )));
}

#[test]
fn maker_shadows_vary_only_confirmation_queue_or_latency() {
    let flags = ShadowFlags {
        maker_optimistic: true,
        maker_queue150: true,
        maker_l2000: true,
        ..ShadowFlags::default()
    };
    let mut p = Pack::with_shadows(
        vec![(signal, account(StrategyId("maker-test"), None))],
        flags,
        4,
    )
    .unwrap();
    market(&mut p, 10, 20);
    tick(&mut p, 10_000);
    let visible = tick(&mut p, 11_000);
    assert!(visible
        .iter()
        .any(|(_, r)| r.variant == AccountVariant::MakerS2Queue150
            && matches!(
                r.kind,
                RecordKind::QuoteVisible {
                    ahead_micros: 30_000_000,
                    ..
                }
            )));
    let batch = sell(&mut p, 11_010, 5000, 25);
    assert!(batch
        .iter()
        .any(|(_, r)| r.variant == AccountVariant::MakerS1Optimistic
            && matches!(r.kind, RecordKind::Fill { .. })));
    assert!(!batch
        .iter()
        .any(|(_, r)| r.variant == AccountVariant::Primary
            && matches!(r.kind, RecordKind::Fill { .. })));
    let visible = tick(&mut p, 12_000);
    assert!(visible
        .iter()
        .any(|(_, r)| r.variant == AccountVariant::MakerS3L2000
            && matches!(
                r.kind,
                RecordKind::QuoteVisible {
                    ahead_micros: 20_000_000,
                    ..
                }
            )));
}

#[test]
fn s019_improves_when_permitted_and_requires_book_confirmation() {
    let mut p = pack("S019");
    open(&mut p, 10_000, W, UP, DOWN);
    book(&mut p, 10_000, UP, &[(6000, 10)], &[(6300, 10)]);
    book(&mut p, 10_000, DOWN, &[(3700, 10)], &[(3900, 10)]);
    let batch = tick(&mut p, 11_000);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::QuoteVisible {
            token: UP,
            price_pips: 6100,
            ahead_micros: 10_000_000,
            ..
        }
    )));
    sell(&mut p, 11_020, 6100, 30);
    assert!(fills(&tick(&mut p, 11_271)).next().is_none());
}

#[test]
fn visible_print_can_confirm_from_the_preceding_book_drop() {
    let mut p = live(8, 5);
    uplvl(&mut p, 10_950, 0);
    let batch = sell(&mut p, 11_010, 5000, 12);
    assert_eq!(elapsed_fill(&batch), 7_000_000);
}

#[test]
fn missing_complement_skips_quote() {
    let mut p = strategy(signal());
    open(&mut p, 10_000, W, UP, DOWN);
    uplvl(&mut p, 10_000, 5);
    let batch = tick(&mut p, 10_000);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::NoFill {
            reason: "complement_stale"
        }
    )));
    assert!(!records(&tick(&mut p, 11_000)).any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
}

#[test]
fn stale_complement_at_visibility_skips_even_with_rest_verification() {
    let mut p = strategy(signal());
    open(&mut p, 9_900, W, UP, DOWN);
    book(&mut p, 9_900, DOWN, &[(4700, 20)], &[(5000, 20)]);
    uplvl(&mut p, 12_000, 5);
    tick(&mut p, 12_000);
    p.apply(Event::BookVerified {
        at_ms: 12_900,
        token: DOWN,
    });
    let batch = tick(&mut p, 13_000);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::NoFill {
            reason: "complement_stale"
        }
    )));
    assert!(!records(&batch).any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
}

#[test]
fn price_beyond_visible_depth_skips_quote() {
    for (own, other) in [(5100, 5100), (4900, 4900)] {
        let mut p = strategy(signal());
        open(&mut p, 10_000, W, UP, DOWN);
        book(&mut p, 10_000, UP, &[(own, 5)], &[(5200, 50)]);
        book(&mut p, 10_000, DOWN, &[(4700, 20)], &[(other, 5)]);
        tick(&mut p, 10_000);
        let batch = tick(&mut p, 11_000);
        assert!(records(&batch).any(|r| matches!(
            r,
            RecordKind::NoFill {
                reason: "queue_unknown"
            }
        )));
        assert!(!records(&batch).any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
    }
}

#[test]
fn own_buy_cannot_fill_even_with_a_confirming_drop() {
    let mut p = live(5, 5);
    tick(&mut p, 11_000);
    uplvl(&mut p, 11_010, 0);
    let batch = print(&mut p, 11_020, UP, TakerSide::Buy, 5000, 25);
    assert_eq!(elapsed_fill(&batch), 0);
    assert!(!records(&batch).any(|r| matches!(r, RecordKind::QueueAdvance { .. })));
    assert_eq!(elapsed_fill(&sell(&mut p, 11_021, 5000, 25)), 20_000_000);
}

#[test]
fn window_close_blocks_prints_without_a_tick() {
    for print_at in [300_000, 300_001] {
        let mut p = strategy(signal());
        open(&mut p, 298_000, W, UP, DOWN);
        uplvl(&mut p, 298_000, 5);
        book(&mut p, 298_000, DOWN, &[(4700, 20)], &[(5000, 5)]);
        tick(&mut p, 298_000);
        let batch = uplvl(&mut p, 299_990, 0);
        assert!(records(&batch).any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
        assert_eq!(elapsed_fill(&sell(&mut p, print_at, 5000, 25)), 0);
        assert!(state(&p).positions().is_empty());
    }
}

#[test]
fn card_end_blocks_prints_without_waiting_for_cancel_latency() {
    let mut p = pack("S019");
    open(&mut p, 267_500, W, UP, DOWN);
    book(&mut p, 267_500, UP, &[(6000, 10)], &[(6200, 20)]);
    book(&mut p, 267_500, DOWN, &[(3700, 20)], &[(3900, 5)]);
    let visible = tick(&mut p, 268_500);
    assert!(records(&visible).any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
    book(&mut p, 268_600, UP, &[(6100, 10)], &[(6200, 20)]);
    book(&mut p, 269_990, UP, &[(5900, 10)], &[(6200, 20)]);
    assert_eq!(elapsed_fill(&sell(&mut p, 270_000, 6100, 25)), 0);
    assert!(state(&p).positions().is_empty());
}

#[test]
fn maker_activation_uses_exact_milliseconds_for_all_latencies() {
    for latency in [500, 1000, 2000] {
        let signal = strategies::by_id("S019").unwrap();
        let mut account = Account::new(signal.id(), CASH, latency, None).unwrap();
        account.registered = Some(REG);
        account.expect_fee(Asset::Btc, 300, FEE);
        let mut p = Pack::new(vec![(signal, account)]).unwrap();
        let decision = 10_375;
        open(&mut p, decision, W, UP, DOWN);
        book(&mut p, decision, UP, &[(6000, 10)], &[(6200, 20)]);
        book(&mut p, decision, DOWN, &[(3700, 20)], &[(3900, 5)]);
        let ready = decision + latency;
        assert!(!records(&tick(&mut p, ready - 1))
            .any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
        assert!(records(&tick(&mut p, ready)).any(|r| matches!(r, RecordKind::QuoteVisible { .. })));
    }
}

#[test]
fn ordinary_cancel_keeps_fractional_activation_live_for_one_second() {
    let mut account = Account::new(StrategyId("maker-test"), CASH, 500, None).unwrap();
    account.registered = Some(REG);
    account.expect_fee(Asset::Btc, 300, FEE);
    let mut p = Pack::new(vec![(signal(), account)]).unwrap();
    market(&mut p, 5, 5);
    tick(&mut p, 10_000);
    tick(&mut p, 10_500);
    cancel(&mut p, 10_600);
    uplvl(&mut p, 11_380, 0);
    assert_eq!(elapsed_fill(&sell(&mut p, 11_400, 5000, 15)), 10_000_000);
    assert_eq!(elapsed_fill(&sell(&mut p, 11_500, 5000, 25)), 0);
}
