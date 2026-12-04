//! Independent account amounts and causal scenarios for the automatic paired loop.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{config::*, decisions::Op, owner::Record, state::*};
use pm_types::Micros;

pub(super) fn config() -> Config {
    Config {
        paired_version: 1,
        policy: "r4-local-fixed-v1".into(),
        parameter_ref: "test-effective-params".into(),
        cash_micros: 10_000_000,
        optimistic: true,
        markets: vec![Market {
            id: 1,
            symbol: Symbol::Btc,
            start_s: 1000,
            quote_start_s: 1000,
            quote_end_s: 1300,
            up: "1".into(),
            down: "2".into(),
            tick_pips: 100,
            min_qty_micros: 1_000_000,
        }],
        params: Params {
            shrink_ppt: 1_000_000_000_000,
            delta_ppt: 20_000_000_000,
            maker_edge_ppt: 50_000_000_000,
            taker_edge_ppt: 50_000_000_000,
            fee_rate_ppt: 64_000_000_000,
            base_qty_micros: 10_000_000,
            market_net_micros: 100_000_000,
            market_cost_micros: 100_000_000,
            total_net_micros: 200_000_000,
            total_cost_micros: 100_000_000,
        },
    }
}
fn event(s: &State, at: u64, input: Input) -> Event {
    Event {
        sequence: s.sequence + 1,
        at_ms: at,
        input,
    }
}
pub(super) fn apply(s: &mut State, at: u64, input: Input) -> Record {
    let e = event(s, at, input);
    let (next, r) = s.plan(e).unwrap();
    *s = next;
    r
}
fn book(market: u64, leg: Leg, at: u64, bid: u32, ask: u32) -> Input {
    Input::Book {
        market,
        leg,
        source_ms: at,
        bids: vec![(bid, 20_000_000)],
        asks: vec![(ask, 20_000_000)],
    }
}
pub(super) fn seeded(c: Config, reference: i64, bid: u32, ask: u32) -> State {
    let mut s = State::new(c).unwrap();
    let points = (980..=1000)
        .map(|t| {
            (
                t * 1000,
                100_000_000_000 + if t % 2 == 0 { 0 } else { 8_000_000 },
            )
        })
        .collect();
    apply(
        &mut s,
        1_000_000,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: false,
            points,
        },
    );
    apply(
        &mut s,
        1_000_000,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(1_000_000, reference)],
        },
    );
    for m in s.config.markets.clone() {
        apply(&mut s, 1_000_000, book(m.id, Leg::Up, 1_000_000, bid, ask));
        apply(
            &mut s,
            1_000_000,
            book(m.id, Leg::Down, 1_000_000, 4000, 6000),
        );
    }
    s
}
#[test]
fn maker_submission_rejects_crossing_arrival_without_spending_shared_cash() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    s.paused = false;
    let spec = Spec {
        id: 1,
        market: 1,
        leg: Leg::Up,
        kind: Kind::Maker,
        price_pips: 4500,
        qty_micros: 1_000_000,
        ready_ms: 1_000_250,
        expires_ms: 1_300_000,
    };
    assert!(s.submission(&spec).unwrap().post_only());
    let mut taker = spec.clone();
    taker.kind = Kind::Fok;
    assert!(!s.submission(&taker).unwrap().post_only());
    let cash = s.execution.book().available_cash().unwrap();
    s.place(spec).unwrap();
    let mut moved = pm_types::DepthBook::default();
    moved
        .snapshot(
            1_000_020,
            &[(
                pm_types::Price::new(3000),
                pm_types::Qty::new(10_000_000).unwrap(),
            )],
            &[(
                pm_types::Price::new(4000),
                pm_types::Qty::new(10_000_000).unwrap(),
            )],
        )
        .unwrap();
    s.venue_mut(1, Leg::Up)
        .unwrap()
        .matcher
        .observe(&moved)
        .unwrap();
    s.now = 1_000_250;
    s.arrive(1).unwrap();
    assert_eq!(s.execution.orders()[&1].phase(), Phase::Rejected);
    assert_eq!(s.execution.orders()[&1].reason, "post_only_cross");
    assert!(s.rows.is_empty());
    assert_eq!(s.execution.book().available_cash().unwrap(), cash);
}

#[test]
fn paired_cash_is_reserved_in_source_order_and_queue_ids_survive_refresh() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    let r = apply(&mut s, 1_000_000, Input::Resume);
    assert_eq!(
        r.decisions
            .steps
            .iter()
            .map(|v| (v.taker, v.leg))
            .collect::<Vec<_>>(),
        vec![
            (false, Leg::Up),
            (false, Leg::Down),
            (true, Leg::Up),
            (true, Leg::Down)
        ]
    );
    assert_eq!(s.execution.orders().len(), 2);
    assert_eq!(s.holds().unwrap(), 8_016_384);
    assert_eq!(s.execution.orders()[&1].spec.leg, Leg::Up);
    assert_eq!(s.execution.orders()[&2].spec.leg, Leg::Down);
    apply(&mut s, 1_000_249, Input::Clock);
    assert!(s
        .execution
        .orders()
        .values()
        .all(|o| o.phase() == Phase::Waiting));
    apply(&mut s, 1_000_250, Input::Clock);
    assert_eq!(s.execution.orders().len(), 2);
    assert!(s
        .execution
        .orders()
        .values()
        .all(|o| o.phase() == Phase::Live));
    assert_eq!(
        s.venue(1, Leg::Up)
            .unwrap()
            .matcher
            .order(pm_types::IntentId::new(1).unwrap())
            .unwrap()
            .arrived_ms,
        1_000_250
    );
}
#[test]
fn every_market_shares_cash_and_down_cannot_reuse_up_reservation() {
    let mut c = config();
    c.cash_micros = 4_010_000;
    let mut second = c.markets[0].clone();
    second.id = 2;
    second.up = "3".into();
    second.down = "4".into();
    c.markets.push(second);
    let mut s = seeded(c, 100_000_000_000, 4000, 6000);
    let r = apply(&mut s, 1_000_000, Input::Resume);
    assert_eq!(s.execution.orders().len(), 1);
    assert_eq!(s.execution.orders()[&1].spec.leg, Leg::Up);
    assert_eq!(s.free_cash().unwrap(), 1808);
    assert!(r
        .decisions
        .steps
        .iter()
        .filter(|v| !v.taker && (v.market == 2 || v.leg == Leg::Down))
        .all(|v| v.reason.ends_with("funding_or_size")));
}
#[test]
fn fills_use_shared_ledger_provisional_inventory_and_explicit_finality() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(&mut s, 1_000_250, Input::Clock);
    apply(
        &mut s,
        1_000_251,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_000_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 4_000_000,
        },
    );
    assert_eq!(s.rows.len(), 1);
    assert_eq!(s.rows[0].shares, 4_000_000);
    assert_eq!(s.rows[0].cash, 1_600_000);
    let token = s.market(1).unwrap().token(Leg::Up).unwrap();
    let l = s.execution.book().ledger(token).unwrap();
    assert_eq!(l.inventory().unwrap(), Micros::new(4_000_000));
    assert_eq!(l.available_shares().unwrap(), Micros::new(0));
    assert_eq!(
        s.execution.book().available_cash().unwrap(),
        Micros::new(8_400_000)
    );
    apply(&mut s, 1_000_252, Input::Pause);
    apply(
        &mut s,
        1_000_253,
        Input::Finality {
            execution: 1,
            reversed: false,
        },
    );
    assert_eq!(
        s.execution
            .book()
            .ledger(token)
            .unwrap()
            .available_shares()
            .unwrap(),
        Micros::new(4_000_000)
    );
    let cash = s.free_cash().unwrap();
    apply(
        &mut s,
        1_000_254,
        Input::Finality {
            execution: 1,
            reversed: false,
        },
    );
    assert_eq!(s.free_cash().unwrap(), cash);
    let before = s.digest().unwrap();
    assert!(s
        .plan(event(
            &s,
            1_000_255,
            Input::Finality {
                execution: 1,
                reversed: true
            }
        ))
        .is_err());
    assert_eq!(s.digest().unwrap(), before);
}
#[test]
fn taker_waits_once_then_uses_matcher_and_curve_fee() {
    let mut c = config();
    c.params.shrink_ppt = 0;
    let mut s = seeded(c, 90_000_000_000, 4000, 4500);
    apply(&mut s, 1_000_000, Input::Resume);
    assert_eq!(s.execution.orders().len(), 2);
    assert!(s.rows.is_empty());
    apply(&mut s, 1_000_249, Input::Clock);
    assert!(s.rows.is_empty());
    apply(&mut s, 1_000_250, book(1, Leg::Up, 1_000_250, 4000, 4500));
    assert_eq!(s.rows.len(), 1);
    let row = &s.rows[0];
    assert!(!row.maker);
    assert_eq!(
        (row.shares, row.cash, row.fee),
        (10_000_000, 4_500_000, 158_400)
    );
    assert_eq!(row.at_ms, 1_000_250);
    assert!(s.venue(1, Leg::Up).unwrap().taken);
    apply(&mut s, 1_000_251, Input::Pause);
    assert_eq!(s.free_cash().unwrap(), 5_341_600);
    apply(
        &mut s,
        1_000_252,
        Input::Finality {
            execution: 1,
            reversed: true,
        },
    );
    assert_eq!(s.free_cash().unwrap(), 10_000_000);
    assert_eq!(s.positions().unwrap()[0].cost_micros, 0);
    assert_eq!(s.execution.book().cash_fees(), Micros::new(0));
}
#[test]
fn taker_failure_does_not_mark_taken_or_invent_fill() {
    let mut c = config();
    c.params.shrink_ppt = 0;
    let mut s = seeded(c, 90_000_000_000, 4000, 4500);
    apply(&mut s, 1_000_000, Input::Resume);
    // Decision limit was .45. A fresh .46 ask fails FOK eligibility.
    apply(&mut s, 1_000_250, book(1, Leg::Up, 1_000_250, 4000, 4600));
    assert!(s.rows.is_empty());
    assert!(!s.venue(1, Leg::Up).unwrap().taken);
    assert!(s.active_id(1, Leg::Up, Kind::WaitingTake).is_none());
}
#[test]
fn cancel_hold_remains_until_deadline_and_old_prints_cannot_fill_new_orders() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(&mut s, 1_000_250, Input::Clock);
    apply(
        &mut s,
        1_000_251,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_000_249,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 20_000_000,
        },
    );
    assert!(s.rows.is_empty());
    // Lower midpoint makes the previous .40 bid ineligible; both replacement
    // and retiring orders still compete for account funds.
    apply(&mut s, 1_000_252, book(1, Leg::Up, 1_000_252, 3000, 4000));
    assert_eq!(s.execution.orders()[&1].cancel_at, Some(1_000_502));
    assert!(s.execution.orders()[&1].active());
    assert!(s.holds().unwrap() >= 4_008_192);
    apply(&mut s, 1_000_501, Input::Clock);
    assert!(s.execution.orders()[&1].active());
    apply(&mut s, 1_000_502, Input::Clock);
    assert!(!s.execution.orders()[&1].active());
}
#[test]
fn gap_and_restart_fence_pending_orders_and_require_paired_coverage() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(&mut s, 1_000_250, Input::BookGap { market: 1 });
    assert_eq!(s.holds().unwrap(), 0);
    assert!(s.rows.is_empty());
    apply(&mut s, 1_000_251, book(1, Leg::Up, 1_000_251, 4000, 6000));
    assert_eq!(s.holds().unwrap(), 0);
    apply(&mut s, 1_000_252, book(1, Leg::Down, 1_000_252, 4000, 6000));
    assert!(s.holds().unwrap() > 0);
    apply(&mut s, 1_000_253, Input::Restart);
    assert!(s.paused);
    assert_eq!(s.holds().unwrap(), 0);
    apply(&mut s, 1_000_254, Input::Resume);
    assert_eq!(s.holds().unwrap(), 0);
    assert!(!s.fresh(1));
}
#[test]
fn malformed_future_and_sequence_errors_leave_owner_plan_unchanged() {
    let s = seeded(config(), 100_000_000_000, 4000, 6000);
    let before = s.digest().unwrap();
    for input in [
        book(1, Leg::Up, 1_000_001, 4000, 6000),
        book(1, Leg::Up, 1_000_000, 6000, 4000),
        Input::Reference {
            symbol: Symbol::Btc,
            twap: false,
            points: vec![(1_000_001, 1)],
        },
        Input::Finality {
            execution: 99,
            reversed: false,
        },
    ] {
        assert!(s.plan(event(&s, 1_000_000, input)).is_err());
        assert_eq!(s.digest().unwrap(), before);
    }
    let mut wrong = event(&s, 1_000_000, Input::Clock);
    wrong.sequence += 1;
    assert!(s.plan(wrong).is_err());
}
#[test]
fn recovery_applies_recorded_operations_while_resimulation_detects_policy_drift() {
    let original = seeded(config(), 100_000_000_000, 4000, 6000);
    let (expected, record) = original
        .plan(event(&original, 1_000_000, Input::Resume))
        .unwrap();
    for resim in [false, true] {
        let mut recovered = original.clone();
        recovered.replay(&record, resim).unwrap();
        assert_eq!(recovered.digest().unwrap(), expected.digest().unwrap());
    }
    // Valid alternate historical decision: omit Down. Recovery reproduces it;
    // resimulation reports that today's policy would make a different choice.
    let mut alternate = record.clone();
    alternate.decisions.steps[1].operations.clear();
    let mut historical = original.clone();
    historical.ingest(&alternate.input).unwrap();
    historical.apply_decisions(&alternate.decisions).unwrap();
    alternate.after = historical.digest().unwrap();
    let mut recovered = original.clone();
    recovered.replay(&alternate, false).unwrap();
    assert_eq!(recovered.execution.orders().len(), 1);
    let mut resim = original.clone();
    assert!(resim.replay(&alternate, true).is_err());
    assert!(matches!(
        record.decisions.steps[0].operations[0],
        Op::Place { .. }
    ));
}
#[test]
fn expired_markets_keep_inventory_and_cost_in_global_risk() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(&mut s, 1_000_250, Input::Clock);
    apply(
        &mut s,
        1_000_251,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_000_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(&mut s, 1_300_000, Input::Clock);
    assert_eq!(s.holds().unwrap(), 0);
    assert_eq!(s.positions().unwrap()[0].cost_micros, 4_000_000);
    assert_eq!(s.positions().unwrap()[0].up_micros, 10_000_000);
    assert_eq!(s.free_cash().unwrap(), 6_000_000);
}

#[test]
fn a_print_older_than_current_depth_cannot_consume_the_new_queue() {
    let mut c = config();
    c.optimistic = false;
    let mut s = seeded(c, 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(&mut s, 1_000_250, book(1, Leg::Up, 1_000_250, 4000, 6000));
    let trade = |at, quantity| Input::Trade {
        market: 1,
        leg: Leg::Up,
        source_ms: at,
        sell_aggressor: true,
        price_pips: 4000,
        qty_micros: quantity,
    };
    apply(&mut s, 1_000_251, trade(1_000_249, 5_000_000));
    apply(&mut s, 1_000_252, trade(1_000_252, 20_000_000));
    assert!(s.rows.is_empty()); // All 20 displayed shares still preceded us.
    apply(&mut s, 1_000_253, trade(1_000_253, 1_000_000));
    assert_eq!(s.rows.len(), 1);
    assert_eq!(s.rows[0].shares, 1_000_000);
}

#[test]
fn recorded_execution_amounts_are_verified_independently_of_the_after_hash() {
    let mut c = config();
    c.params.shrink_ppt = 0;
    let mut s = seeded(c, 90_000_000_000, 4000, 4500);
    apply(&mut s, 1_000_000, Input::Resume);
    let (_, mut record) = s
        .plan(event(
            &s,
            1_000_250,
            book(1, Leg::Up, 1_000_250, 4000, 4500),
        ))
        .unwrap();
    assert_eq!(record.executions.len(), 1);
    record.executions[0].fee += 1;
    assert!(s.replay(&record, false).is_err());
}

#[test]
fn fragmented_fill_rounding_is_reserved_inside_market_and_total_cost_caps() {
    for total in [false, true] {
        let mut c = config();
        c.cash_micros = 100_000_000;
        if total {
            c.params.total_cost_micros = 4_000_000;
        } else {
            c.params.market_cost_micros = 4_000_000;
        }
        let mut s = seeded(c, 100_000_000_000, 4000, 6000);
        apply(&mut s, 1_000_000, Input::Resume);
        assert_eq!(s.execution.orders().len(), 1);
        assert_eq!(s.execution.orders()[&1].spec.qty_micros, 9_970_000);
        assert_eq!(s.holds().unwrap(), 3_996_192);
        apply(&mut s, 1_000_250, Input::Clock);
        for qty in [1, 1, 1, 9_969_997] {
            apply(
                &mut s,
                1_000_251,
                Input::Trade {
                    market: 1,
                    leg: Leg::Up,
                    source_ms: 1_000_251,
                    sell_aggressor: true,
                    price_pips: 4000,
                    qty_micros: qty,
                },
            );
        }
        assert_eq!(s.rows.len(), 4);
        assert_eq!(s.positions().unwrap()[0].cost_micros, 3_988_002);
        assert!(s.positions().unwrap()[0].cost_micros + s.holds().unwrap() <= 4_000_000);
    }
}

#[test]
fn sigma_stale_keeps_resting_quote_until_last_good_valuation_expires() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(&mut s, 1_000_250, Input::Clock);
    apply(&mut s, 1_002_500, book(1, Leg::Up, 1_002_500, 4000, 6000));
    apply(&mut s, 1_002_500, book(1, Leg::Down, 1_002_500, 4000, 6000));
    let stale = apply(&mut s, 1_002_501, Input::Clock);
    assert_eq!(stale.decisions.valuations[0].reason, "SigmaStale");
    assert!(stale.decisions.valuations[0].fair_value_ppt.is_none());
    assert!(s.execution.orders()[&1].active());
    assert_eq!(s.execution.orders()[&1].cancel_at, None);
    apply(&mut s, 1_007_500, Input::Clock);
    assert_eq!(s.execution.orders()[&1].cancel_at, None);
    apply(&mut s, 1_007_501, Input::Clock);
    assert_eq!(s.execution.orders()[&1].cancel_at, Some(1_007_751));
    apply(&mut s, 1_007_751, Input::Clock);
    assert!(!s.execution.orders()[&1].active());
}

#[test]
fn missing_depth_retries_with_original_valuation_when_book_returns() {
    let mut c = config();
    c.params.shrink_ppt = 0;
    let mut s = seeded(c, 100_000_000_000, 5000, 6000);
    let mut recovery = s.clone();
    let resumed = apply(&mut s, 1_000_000, Input::Resume);
    assert!(resumed.decisions.steps[0].operations.is_empty());
    recovery.replay(&resumed, false).unwrap();
    let missing = apply(
        &mut s,
        1_002_501,
        Input::Book {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_002_501,
            bids: vec![],
            asks: vec![],
        },
    );
    assert_eq!(missing.decisions.steps[0].reason, "MissingBook");
    assert!(missing.decisions.steps[0].operations.is_empty());
    recovery.replay(&missing, false).unwrap();
    let up = apply(&mut s, 1_002_502, book(1, Leg::Up, 1_002_502, 4000, 6000));
    assert!(up.decisions.steps[0].operations.is_empty());
    recovery.replay(&up, false).unwrap();
    let refreshed = apply(&mut s, 1_002_503, book(1, Leg::Down, 1_002_503, 4000, 6000));
    assert_eq!(refreshed.decisions.valuations[0].reason, "SigmaStale");
    assert!(matches!(
        refreshed.decisions.steps[0].operations.as_slice(),
        [Op::Place { spec }] if spec.price_pips == 4000 && spec.kind == Kind::Maker
    ));
    assert_eq!(
        recovery.plan(refreshed.input.clone()).unwrap().1.decisions,
        refreshed.decisions
    );
}

#[test]
fn crossing_intent_joins_bid_and_retries_if_book_moves_before_arrival() {
    let mut c = config();
    c.params.shrink_ppt = 0;
    c.params.taker_edge_ppt = 990_000_000_000;
    let mut s = seeded(c, 100_000_000_000, 3900, 4000);
    let initial = apply(&mut s, 1_000_000, Input::Resume);
    assert!(initial.decisions.valuations[0].fair_value_ppt.unwrap() > 420_000_000_000);
    assert!(matches!(
        initial.decisions.steps[0].operations.as_slice(),
        [Op::Place { spec }] if spec.price_pips == 3900 && spec.kind == Kind::Maker
    ));
    let moved = apply(&mut s, 1_000_250, book(1, Leg::Up, 1_000_250, 3500, 3900));
    assert_eq!(s.execution.orders()[&1].reason, "post_only_cross");
    let operations = &moved.decisions.steps[0].operations;
    assert_eq!(operations.len(), 1);
    let spec = operations
        .iter()
        .find_map(|op| match op {
            Op::Place { spec } => Some(spec),
            _ => None,
        })
        .unwrap();
    assert_eq!(spec.price_pips, 3500);
    assert!(s.submission(spec).unwrap().post_only());
    apply(&mut s, 1_000_500, Input::Clock);
    assert_eq!(s.execution.orders()[&spec.id].phase(), Phase::Live);
    assert!(s.rows.is_empty());
}
