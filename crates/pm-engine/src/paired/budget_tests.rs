//! Independent cash/share examples at the paired policy, matcher and replay boundary.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{
    config::{Config, Leg, Symbol},
    owner::{hash, Record},
    parameters::Document,
    state::*,
    tests::{apply, config, seeded},
};
use crate::strategy_runtime::budget::{Profile, ShareLimits};

fn document(s: &State, btc: i64, eth: i64) -> Document {
    let mut d = s.effective_parameters().document;
    d.reference = "synthetic-paired-budget".into();
    for p in &mut d.profiles {
        p.shrink_ppt = 0;
        p.maker_edge_ppt = 1_000_000_000_000;
        p.base_qty_micros = 2_000_000;
        p.fee_rate_ppt = 100_000_000_000;
    }
    d.v3_budget_taker = Some(Profile {
        version: 1,
        share_limits: ShareLimits::NominalTargets,
        btc_cash_cap_micros: btc,
        eth_cash_cap_micros: eth,
        fee_rate_bound_ppt: 100_000_000_000,
    });
    d
}
fn checked(s: &mut State, at: u64, input: Input) -> Record {
    let previous = s.clone();
    let record = apply(s, at, input);
    for resim in [false, true] {
        let mut replay = previous.clone();
        replay.replay(&record, resim).unwrap();
        assert_eq!(replay.digest().unwrap(), s.digest().unwrap());
    }
    record
}
fn publish(s: &mut State, d: Document) {
    let expected = hash(&s.effective_parameters()).unwrap();
    checked(
        s,
        s.now,
        Input::Parameters {
            expected,
            document: d,
        },
    );
}
fn ready(c: Config, btc: i64, eth: i64) -> State {
    let mut s = seeded(c, 90_000_000_000, 1000, 2000);
    if s.config.markets.iter().any(|m| m.symbol == Symbol::Eth) {
        for twap in [false, true] {
            let r = &s.references[&Symbol::Btc];
            let points = if twap { r.twap.clone() } else { r.spot.clone() };
            checked(
                &mut s,
                1_000_000,
                Input::Reference {
                    symbol: Symbol::Eth,
                    twap,
                    points,
                },
            );
        }
    }
    let d = document(&s, btc, eth);
    publish(&mut s, d);
    s
}
fn spec(s: &State, market: u64, kind: Kind, price: u32, qty: i64) -> Spec {
    Spec {
        id: s.next_id,
        market,
        leg: Leg::Up,
        kind,
        price_pips: price,
        qty_micros: qty,
        ready_ms: s.now + if kind == Kind::Fok { 0 } else { 250 },
        expires_ms: s.market(market).unwrap().quote_end_s * 1000,
    }
}
fn book(market: u64, at: u64, asks: Vec<(u32, i64)>) -> Input {
    Input::Book {
        market,
        leg: Leg::Up,
        source_ms: at,
        bids: vec![(500, 20_000_000)],
        asks,
    }
}
fn two_assets(cash: i64) -> Config {
    let mut c = config();
    c.cash_micros = cash;
    let mut eth = c.markets[0].clone();
    eth.id = 2;
    eth.symbol = Symbol::Eth;
    eth.up = "3".into();
    eth.down = "4".into();
    c.markets.push(eth);
    c
}

#[test]
fn budget_profile_rejects_ambiguous_amounts_and_preserves_publication_guards() {
    let mut s = seeded(config(), 90_000_000_000, 1000, 2000);
    let valid = document(&s, 400_000, 0);
    let before = s.digest().unwrap();
    for case in 0..4 {
        let mut d = valid.clone();
        let p = d.v3_budget_taker.as_mut().unwrap();
        match case {
            0 => p.btc_cash_cap_micros = 405_000,
            1 => p.fee_rate_bound_ppt = 99_000_000_000,
            2 => p.btc_cash_cap_micros = 0,
            _ => p.version = 2,
        }
        assert!(s
            .plan(Event {
                sequence: s.sequence + 1,
                at_ms: s.now,
                input: Input::Parameters {
                    expected: hash(&s.effective_parameters()).unwrap(),
                    document: d,
                },
            })
            .is_err());
        assert_eq!(s.digest().unwrap(), before);
    }
    s.paused = false;
    assert!(s
        .configure(hash(&s.effective_parameters()).unwrap(), &valid)
        .is_err());
    s.place(spec(&s, 1, Kind::Maker, 500, 1_000_000)).unwrap();
    // Exercise the drained guard independently of the pause guard.
    s.paused = true;
    assert!(s
        .configure(hash(&s.effective_parameters()).unwrap(), &valid)
        .is_err());
    s.finish(1, "test_drained").unwrap();
    publish(&mut s, valid);
    assert_eq!(s.effective_parameters().revision, 1);
}

#[test]
fn budget_waits_for_new_depth_then_buys_more_shares_at_the_improved_price() {
    let mut s = ready(config(), 400_000, 0);
    checked(&mut s, 1_000_000, Input::Resume);
    assert_eq!(s.execution.orders().len(), 1);
    let waiting = &s.execution.orders()[&1];
    assert_eq!(waiting.spec.kind, Kind::WaitingTake);
    assert_eq!(waiting.held().unwrap(), 448_192);
    assert_eq!(waiting.remaining(), 2_000_000);
    assert!(s
        .venue(1, Leg::Up)
        .unwrap()
        .matcher
        .orders()
        .next()
        .is_none());
    for at in [1_000_249, 1_000_250, 1_000_499] {
        checked(&mut s, at, Input::Clock);
        assert!(s.rows.is_empty());
        assert!(s.execution.orders()[&1].active());
        assert_eq!(s.holds().unwrap(), 448_192);
    }
    checked(
        &mut s,
        1_000_500,
        book(1, 1_000_500, vec![(1000, 20_000_000)]),
    );
    assert_eq!(s.rows.len(), 1);
    // 0.40 / 0.10 = 4 shares; fee = 4 * 0.10 * 0.90 * 0.10 = 0.036.
    let row = &s.rows[0];
    assert_eq!(
        (row.shares, row.cash, row.fee),
        (4_000_000, 400_000, 36_000)
    );
    let filled = &s.execution.orders()[&row.order];
    assert_eq!(filled.spec.qty_micros, 2_000_000);
    assert_eq!(filled.phase(), Phase::Finished);
    assert_eq!(filled.remaining(), 0);
    assert_eq!(filled.held().unwrap(), 0);
    let v = serde_json::to_value(filled).unwrap();
    assert_eq!(v["budget"]["cash_micros"], 400_000);
    assert_eq!(v["budget"]["minimum_shares_micros"], 2_000_000);
    assert_eq!(v["budget"]["actual_shares_micros"], 4_000_000);
    assert_eq!(v["budget"]["gross_spent_micros"], 400_000);
    assert_eq!(v["budget"]["cash_fees_micros"], 36_000);
    assert_eq!(s.free_cash().unwrap(), 9_564_000);
    assert_eq!(s.positions().unwrap()[0].up_micros, 4_000_000);
    assert_eq!(s.positions().unwrap()[0].cost_micros, 436_000);
    checked(&mut s, 1_000_501, Input::Clock);
    assert_eq!(s.rows.len(), 1);
}

#[test]
fn cash_depth_must_cover_the_budget_not_just_the_nominal_share_target() {
    let mut s = ready(config(), 400_000, 0);
    checked(&mut s, 1_000_000, Input::Resume);
    // Three shares cover the nominal two-share target, but only cost 0.30.
    let r = checked(
        &mut s,
        1_000_250,
        book(1, 1_000_250, vec![(1000, 3_000_000)]),
    );
    assert!(r
        .decisions
        .steps
        .iter()
        .any(|v| v.reason.ends_with(":budget_cash_depth")));
    assert!(s.rows.is_empty());
    assert_eq!(s.holds().unwrap(), 0);
    assert_eq!(s.free_cash().unwrap(), 10_000_000);
    assert!(!s.venue(1, Leg::Up).unwrap().taken);
}

#[test]
fn budget_fok_rollback_preserves_multilevel_shadow_depth_and_per_price_fees() {
    let mut s = ready(config(), 400_000, 0);
    checked(
        &mut s,
        1_000_000,
        book(1, 1_000_000, vec![(1000, 1_000_000), (2000, 1_000_000)]),
    );
    s.paused = false;
    // Available gross cash is 0.30: a 0.40 FOK must consume nothing.
    s.place(spec(&s, 1, Kind::Fok, 2000, 2_000_000)).unwrap();
    assert!(s.rows.is_empty());
    assert_eq!(s.execution.orders()[&1].phase(), Phase::Finished);
    assert_eq!(s.free_cash().unwrap(), 10_000_000);
    // The rejected attempt leaves both levels available for a 0.30 order.
    s.place(spec(&s, 1, Kind::Fok, 2000, 1_500_000)).unwrap();
    assert_eq!(
        s.rows
            .iter()
            .map(|r| (r.shares, r.cash, r.fee))
            .collect::<Vec<_>>(),
        vec![(1_000_000, 100_000, 9_000), (1_000_000, 200_000, 16_000)]
    );
    assert_eq!(s.free_cash().unwrap(), 9_675_000);
    // Repeating public depth does not replenish the already consumed liquidity.
    s.ingest(&Event {
        sequence: s.sequence + 1,
        at_ms: s.now,
        input: book(1, s.now, vec![(1000, 1_000_000), (2000, 1_000_000)]),
    })
    .unwrap();
    s.place(spec(&s, 1, Kind::Fok, 2000, 1_500_000)).unwrap();
    assert_eq!(s.rows.len(), 2);
    assert_eq!(s.free_cash().unwrap(), 9_675_000);
}

#[test]
fn symbol_caps_share_one_cash_owner_and_disabled_takers_cannot_fall_back() {
    let mut s = ready(two_assets(1_000_000), 400_000, 200_000);
    let mut d = s.effective_parameters().document;
    d.profiles[1].fee_rate_ppt = 50_000_000_000;
    publish(&mut s, d);
    checked(&mut s, 1_000_000, Input::Resume);
    assert_eq!(s.holds().unwrap(), 676_384);
    assert_eq!(s.execution.orders()[&1].held().unwrap(), 448_192);
    assert_eq!(s.execution.orders()[&2].held().unwrap(), 228_192);
    assert_eq!(s.execution.orders()[&2].remaining(), 1_000_000);
    checked(
        &mut s,
        1_000_250,
        book(1, 1_000_250, vec![(1000, 20_000_000)]),
    );
    checked(
        &mut s,
        1_000_251,
        book(2, 1_000_251, vec![(1000, 20_000_000)]),
    );
    assert_eq!(
        s.rows
            .iter()
            .map(|r| (r.market, r.shares, r.cash, r.fee))
            .collect::<Vec<_>>(),
        vec![
            (1, 4_000_000, 400_000, 36_000),
            (2, 2_000_000, 200_000, 9_000)
        ]
    );
    assert_eq!(s.free_cash().unwrap(), 355_000);

    let mut limited = ready(two_assets(600_000), 400_000, 200_000);
    checked(&mut limited, 1_000_000, Input::Resume);
    assert_eq!(limited.execution.orders().len(), 1);
    assert_eq!(limited.free_cash().unwrap(), 151_808);

    let mut disabled = ready(two_assets(10_000_000), 400_000, 0);
    checked(&mut disabled, 1_000_000, Input::Resume);
    assert!(disabled
        .execution
        .orders()
        .values()
        .all(|o| o.spec.market == 1));
    let before = disabled.digest().unwrap();
    assert!(disabled
        .place(spec(&disabled, 2, Kind::Fok, 2000, 2_000_000))
        .is_err());
    assert_eq!(disabled.digest().unwrap(), before);
    let maker = spec(&disabled, 2, Kind::Maker, 500, 1_000_000);
    let id = maker.id;
    disabled.place(maker).unwrap();
    let maker = &disabled.execution.orders()[&id];
    assert!(maker.core().risk().intent().budget().is_none());
    assert_eq!(maker.held().unwrap(), 58_192);
    assert!(serde_json::to_value(maker).unwrap().get("budget").is_none());
}

#[test]
fn cash_grid_and_signed_minimum_are_checked_before_reserving_money() {
    let mut s = ready(config(), 400_000, 0);
    s.paused = false;
    let before = s.digest().unwrap();
    assert!(s.place(spec(&s, 1, Kind::Fok, 2000, 3_000_000)).is_err());
    assert_eq!(s.digest().unwrap(), before);
    s.venue_mut(1, Leg::Up).unwrap().tick_pips = 1;
    let before = s.digest().unwrap();
    // 1 * 0.3333 floors to 0.33 cash: 0.990099 shares misses the market minimum.
    assert!(s.place(spec(&s, 1, Kind::Fok, 3333, 1_000_000)).is_err());
    assert_eq!(s.digest().unwrap(), before);
}

#[test]
fn old_budget_finality_and_taken_survive_profile_changes_and_order_retirement() {
    let mut filled = ready(config(), 400_000, 0);
    checked(&mut filled, 1_000_000, Input::Resume);
    checked(
        &mut filled,
        1_000_250,
        book(1, 1_000_250, vec![(1000, 20_000_000)]),
    );
    for retire in [false, true] {
        let mut s = filled.clone();
        let order = s.rows[0].order;
        let old = serde_json::to_value(&s.execution.orders()[&order]).unwrap();
        if retire {
            while s.execution.orders().len() < 256 {
                let q = spec(&s, 1, Kind::Maker, 500, 1_000_000);
                let id = q.id;
                s.place(q).unwrap();
                s.finish(id, "test_cancel").unwrap();
            }
        }
        checked(&mut s, 1_000_251, Input::Pause);
        assert_eq!(s.retired(order), retire);
        let mut d = s.effective_parameters().document;
        d.v3_budget_taker = None;
        for p in &mut d.profiles {
            p.fee_rate_ppt = 0;
        }
        publish(&mut s, d);
        if !retire {
            assert_eq!(
                serde_json::to_value(&s.execution.orders()[&order]).unwrap(),
                old
            );
        }
        for reversed in [false, true] {
            let mut settled = s.clone();
            for at in [1_000_252, 1_000_253] {
                checked(
                    &mut settled,
                    at,
                    Input::Finality {
                        execution: 1,
                        reversed,
                    },
                );
            }
            assert_eq!(
                settled.free_cash().unwrap(),
                if reversed { 10_000_000 } else { 9_564_000 }
            );
            assert_eq!(
                settled.execution.book().settled_cash().micros(),
                settled.free_cash().unwrap()
            );
            assert_eq!(
                settled.execution.book().cash_fees().micros(),
                if reversed { 0 } else { 36_000 }
            );
            assert_eq!(
                settled.positions().unwrap()[0].up_micros,
                if reversed { 0 } else { 4_000_000 }
            );
            assert!(settled.venue(1, Leg::Up).unwrap().taken);
            checked(&mut settled, 1_000_254, Input::Resume);
            assert_eq!(settled.rows.len(), 1);
            assert!(settled.execution.orders().values().all(|o| !o.active()));
        }
    }
}
