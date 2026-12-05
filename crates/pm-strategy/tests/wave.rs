//! Replay the ten Sage signals at binding checkpoints, with shared underlying
//! data and explicit book freshness. Rejected: stubbing computed fair values.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod support;
use pm_strategy::{account::RecordKind, *};
use support::*;

const BASE: i64 = 100_000_000;
fn id(asset: Asset, len_s: u32) -> WindowId {
    WindowId {
        asset,
        t0_s: 1000,
        len_s,
    }
}
fn noise(s: u64) -> i64 {
    if s.is_multiple_of(2) {
        BASE
    } else {
        BASE + 1000
    }
}
fn warm(p: &mut Pack, assets: &[Asset], last: u64, value: impl Fn(Asset, u64) -> i64) {
    for s in 0..=last {
        for &a in assets {
            spot(p, s, a, value(a, s));
        }
        tick(p, s * 1000);
    }
}
fn step(p: &mut Pack, w: WindowId, s: u64, price: i64, bid: u32, ask: u32) -> Batch {
    let mut batch = spot(p, s, w.asset, price);
    both(p, s * 1000, bid, ask, 40);
    batch.extend(tick(p, s * 1000));
    batch
}
fn decided_for(batch: &Batch, token: OutcomeId) -> bool {
    records(batch).any(|r| matches!(r, RecordKind::Decision { intent: Intent::Take { token: t, .. }, .. } if *t == token))
}
fn opened(p: &mut Pack, w: WindowId, k: i64) {
    open(p, 990_000, w, UP, DOWN);
    strike(p, 990_000, w, k, StrikeSource::Gamma);
}

#[test]
fn s066_requires_lagging_prediction_market() {
    let w = id(Asset::Btc, 300);
    let mut p = pack("S066");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE);
    for s in 990..1020 {
        step(&mut p, w, s, noise(s), 4900, 5100);
    }
    let gate = step(&mut p, w, 1020, BASE + 100_000, 4900, 5100);
    assert!(decided_for(&gate, UP));
    let caught_up = book(&mut p, 1_020_500, UP, &[(9999, 50)], &[]);
    assert!(!records(&caught_up).any(|r| matches!(r, RecordKind::BookCatchup { .. })));
    let caught_up = book(&mut p, 1_020_600, UP, &[(9999, 50)], &[(9999, 50)]);
    assert!(records(&caught_up).any(|r| matches!(r, RecordKind::BookCatchup { delay_ms: 600, .. })));
}

#[test]
fn s029_skips_proxy_and_fires_after_gamma_flip() {
    let w = id(Asset::Eth, 300);
    let mut p = pack("S029");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    open(&mut p, 990_000, w, UP, DOWN);
    for s in 990..1250 {
        step(
            &mut p,
            w,
            s,
            noise(s) + i64::from(s >= 1240) * 100_000,
            4800,
            5000,
        );
    }
    let proxy = step(&mut p, w, 1250, BASE + 100_000, 4800, 5000);
    let window = p.market().window(w).unwrap();
    assert_eq!(
        p.market().strike(window).unwrap().source,
        StrikeSource::Proxy
    );
    assert!(!decided_for(&proxy, UP));
    strike(&mut p, 1_250_100, w, BASE, StrikeSource::Gamma);
    let live = step(&mut p, w, 1251, BASE + 100_000, 4800, 5000);
    assert!(decided_for(&live, UP));
}

#[test]
fn s099_uses_only_15m_gamma_and_logs_top_five_dollars() {
    let w = id(Asset::Eth, 900);
    let mut p = pack("S099");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE - 100_000);
    let short = id(Asset::Eth, 300);
    open(&mut p, 990_000, short, OutcomeId(3), OutcomeId(4));
    strike(&mut p, 990_000, short, BASE + 200_000, StrikeSource::Gamma);
    for s in 990..1780 {
        step(&mut p, w, s, noise(s), 4800, 5000);
    }
    fee(&mut p, 1_780_000, w, FEE);
    let result = step(&mut p, w, 1780, BASE, 4800, 5000);
    assert!(decided_for(&result, UP));
    let evidence = records(&result)
        .find_map(|r| match r {
            RecordKind::Decision { evidence, .. } => Some(evidence),
            _ => None,
        })
        .unwrap();
    assert_eq!(evidence.horizon_s, 900);
    assert_eq!(evidence.strike.unwrap().k_micros, BASE - 100_000);
    assert_eq!(
        evidence.books.first().unwrap().bid_depth5_usd_micros,
        19_200_000
    );
    assert_eq!(
        evidence.books.first().unwrap().ask_depth5_usd_micros,
        20_000_000
    );
}

#[test]
fn s083_scores_eth_with_adjusted_spot() {
    let w = id(Asset::Eth, 300);
    let mut p = pack("S083");
    warm(&mut p, &[Asset::Btc, Asset::Eth], 989, |_, s| noise(s));
    opened(&mut p, w, BASE);
    for s in 990..1030 {
        spot(&mut p, s, Asset::Btc, noise(s));
        step(&mut p, w, s, noise(s), 4800, 5000);
    }
    spot(&mut p, 1030, Asset::Btc, BASE + 100_000);
    let batch = step(&mut p, w, 1030, BASE + 1000, 4800, 5000);
    assert!(decided_for(&batch, UP));
    assert!(
        records(&batch).any(|r| matches!(r, RecordKind::Decision { evidence, .. }
        if evidence.p_model_ppm.unwrap() > evidence.fvn_up_ppm.unwrap()))
    );
}

#[test]
fn s077_uses_first_healthy_second_at_each_checkpoint() {
    let w = id(Asset::Btc, 900);
    let mut p = pack("S077");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE - 100_000);
    for s in 990..=1601 {
        spot(&mut p, s, w.asset, noise(s));
        if s.is_multiple_of(100) {
            fee(&mut p, s * 1000, w, FEE);
        }
        let healthy = !matches!(s, 1297..=1301);
        if healthy {
            both(&mut p, s * 1000, 4800, 5000, 4);
        }
        if !(1298..=1302).contains(&s) && s != 1600 && s != 1601 {
            tick(&mut p, s * 1000);
            continue;
        }
        let batch = tick(&mut p, s * 1000);
        assert_eq!(
            decided_for(&batch, UP),
            s == 1302 || s == 1600,
            "second {s}"
        );
    }
}

#[test]
fn s068_does_not_decide_without_q90() {
    let w = id(Asset::Btc, 300);
    let configured = strategies::s068::S068(strategies::s068::Params {
        btc_q90_usd_micros: Some(1_000_000),
        ..Default::default()
    });
    let mut p = strategy(Box::new(configured));
    let mut missing = pack("S068");
    for replay in [&mut p, &mut missing] {
        warm(replay, &[w.asset], 989, |_, s| noise(s));
        opened(replay, w, BASE + 100_000);
        for s in 990..1060 {
            step(replay, w, s, noise(s), 4900, 5100);
        }
        spot(replay, 1060, w.asset, BASE);
        both(replay, 1_060_000, 4900, 5100, 40);
        print(replay, 1_060_000, UP, TakerSide::Buy, 5000, 50);
        print(replay, 1_060_000, DOWN, TakerSide::Sell, 5000, 20);
        print(replay, 1_060_000, UP, TakerSide::Sell, 5000, 10);
        print(replay, 1_060_000, DOWN, TakerSide::Buy, 5000, 5);
        assert_eq!(
            replay.market().ofi_30(replay.market().window(w).unwrap()),
            Some(27_500_000)
        );
    }
    assert!(decided_for(&tick(&mut p, 1_060_000), DOWN));
    assert!(!decided_for(&tick(&mut missing, 1_060_000), DOWN));
}

#[test]
fn s101_decides_and_executes_on_next_window_before_open() {
    let w = id(Asset::Btc, 300);
    let mut p = pack("S101");
    warm(&mut p, &[w.asset], 939, |_, s| noise(s));
    open(&mut p, 940_000, w, UP, DOWN);
    let current = WindowId { t0_s: 700, ..w };
    open(&mut p, 940_000, current, OutcomeId(3), OutcomeId(4));
    for s in 940..990 {
        step(&mut p, w, s, noise(s), 4900, 5100);
    }
    let batch = step(&mut p, w, 990, BASE + 200_000, 4900, 5100);
    assert!(decided_for(&batch, UP));
    assert!(batch.iter().any(|(_, r)| r.window == Some(w)
        && matches!(&r.kind,
        RecordKind::Decision { evidence, .. } if evidence.t_rel_s == -10 && evidence.seeded_quotes
            && evidence.khat_proj_micros.unwrap() > BASE)));
    let batch = step(&mut p, w, 991, BASE + 200_000, 4900, 5100);
    assert!(batch.iter().any(|(_, r)| r.window == Some(w)
        && matches!(
            r.kind,
            RecordKind::Fill {
                fill_at_ms: 991_000,
                ..
            }
        )));
    let basis = strike(&mut p, 1_110_000, w, BASE + 10_000, StrikeSource::Gamma);
    assert!(records(&basis).any(|r| matches!(r, RecordKind::StrikeBasis { .. })));
}

#[test]
fn s021_joins_favourite_and_cancels_on_adverse_jump() {
    let w = id(Asset::Eth, 300);
    let mut p = pack("S021");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE - 50_000);
    for s in 990..1030 {
        step(&mut p, w, s, BASE, 4900, 5100);
    }
    let post = step(&mut p, w, 1030, BASE, 4900, 5100);
    assert!(records(&post).any(|r| matches!(
        r,
        RecordKind::Decision {
            intent: Intent::MakerSingle {
                token: UP,
                price_pips: 4900,
                ..
            },
            ..
        }
    )));
    let visible = step(&mut p, w, 1031, BASE, 4900, 5100);
    assert!(records(&visible).any(|r| matches!(r, RecordKind::QuoteVisible { token: UP, .. })));
    step(&mut p, w, 1032, BASE - 150_000, 4900, 5100);
    let cancelled = step(&mut p, w, 1033, BASE - 150_000, 4900, 5100);
    assert!(records(&cancelled).any(|r| matches!(r, RecordKind::QuoteCancel { token: UP, .. })));
}

fn pair() -> (Pack, WindowId) {
    let w = id(Asset::Eth, 300);
    let mut p = pack("S024");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE - 50_000);
    for s in 990..=1006 {
        spot(&mut p, s, w.asset, BASE);
        book(
            &mut p,
            s * 1000,
            UP,
            &[(5000, 20)],
            &[(5300, 20), (5500, 20)],
        );
        book(&mut p, s * 1000, DOWN, &[(4500, 20)], &[(5000, 20)]);
        let batch = tick(&mut p, s * 1000);
        if s == 1005 {
            assert!(records(&batch).any(|r| matches!(
                r,
                RecordKind::Decision {
                    intent: Intent::MakerPair {
                        up_pips: 5000,
                        down_pips: 4500,
                        ..
                    },
                    ..
                }
            )));
        }
    }
    print(&mut p, 1_006_030, UP, TakerSide::Sell, 4900, 5);
    book(
        &mut p,
        1_006_040,
        UP,
        &[(4900, 20)],
        &[(5300, 20), (5500, 20)],
    );
    (p, w)
}

#[test]
fn s024_merges_complete_pairs_for_one_dollar_per_set() {
    let (mut p, w) = pair();
    print(&mut p, 1_006_070, DOWN, TakerSide::Sell, 4400, 5);
    let batch = book(&mut p, 1_006_080, DOWN, &[(4400, 20)], &[(5000, 20)]);
    assert!(records(&batch).any(|r| matches!(
        r,
        RecordKind::Merge {
            shares_micros: 105_000_000,
            pnl_micros: 5_250_000,
            accounting_only: true
        }
    )));
    assert!(!state(&p).positions().contains_key(&w));
    assert_eq!(state(&p).cash_micros(), CASH + 5_250_000);
}

#[test]
fn s024_cancels_unmatched_leg_at_240_and_reports_single_leg_pnl() {
    let (mut p, w) = pair();
    for s in 1007..=1241 {
        let mut batch = spot(&mut p, s, w.asset, BASE);
        batch.extend(book(
            &mut p,
            s * 1000,
            UP,
            &[(4900, 20)],
            &[(5300, 20), (5500, 20)],
        ));
        book(&mut p, s * 1000, DOWN, &[(4500, 20)], &[(5000, 20)]);
        batch.extend(tick(&mut p, s * 1000));
        if s == 1240 {
            assert!(
                records(&batch).any(|r| matches!(r, RecordKind::QuoteCancel { token: DOWN, .. }))
            );
        }
    }
    print(&mut p, 1_241_030, DOWN, TakerSide::Sell, 4400, 200);
    let batch = book(&mut p, 1_241_040, DOWN, &[(4400, 20)], &[(5000, 20)]);
    assert_eq!(fills(&batch).count(), 0);
    let outcome = p.apply(Event::WindowResolved {
        at_ms: 1_300_000,
        window: w,
        up_won: true,
    });
    assert!(records(&outcome).any(|r| matches!(
        r,
        RecordKind::Settle {
            single_leg_pnl_micros: Some(52_500_000),
            ..
        }
    )));
}

#[test]
fn s022_requotes_when_fv_moves_at_thirty_second_grid() {
    let w = id(Asset::Btc, 900);
    let mut p = pack("S022");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE);
    for s in 990..=1090 {
        let price = if s == 1090 { BASE + 2000 } else { noise(s) };
        let batch = step(&mut p, w, s, price, 4900, 5100);
        let post = records(&batch).any(|r| {
            matches!(
                r,
                RecordKind::Decision {
                    intent: Intent::MakerPair { .. },
                    ..
                }
            )
        });
        assert_eq!(post, matches!(s, 1060 | 1090), "second {s}");
    }
}

#[test]
fn s024_retries_when_the_first_follower_bid_is_below_minimum() {
    let w = id(Asset::Eth, 300);
    let mut p = pack("S024");
    warm(&mut p, &[w.asset], 989, |_, s| noise(s));
    opened(&mut p, w, BASE - 50_000);
    for s in 990..=1006 {
        spot(&mut p, s, w.asset, BASE);
        let (up_bid, down_bid) = if s == 1005 { (9100, 400) } else { (5000, 4500) };
        book(&mut p, s * 1000, UP, &[(up_bid, 20)], &[(up_bid + 300, 20)]);
        book(
            &mut p,
            s * 1000,
            DOWN,
            &[(down_bid, 20)],
            &[(down_bid + 500, 20)],
        );
        let batch = tick(&mut p, s * 1000);
        let posted = records(&batch).any(|r| {
            matches!(
                r,
                RecordKind::Decision {
                    intent: Intent::MakerPair { .. },
                    ..
                }
            )
        });
        assert_eq!(posted, s == 1006, "at second {s}");
    }
}
