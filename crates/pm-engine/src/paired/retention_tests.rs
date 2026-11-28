//! Independent balances and compatibility at the order-history boundary.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{
    config::Leg,
    owner::Record,
    state::*,
    tests::{apply, config, seeded},
};

fn reserve(s: &mut State) -> u64 {
    let id = s.next_id;
    s.place(Spec {
        id,
        market: 1,
        leg: Leg::Up,
        kind: Kind::Maker,
        price_pips: 4000,
        qty_micros: 1_000_000,
        ready_ms: s.now + 250,
        expires_ms: 1_300_000,
    })
    .unwrap();
    id
}

fn terminal(s: &mut State) {
    let id = reserve(s);
    s.finish(id, "test_cancel").unwrap();
}

#[test]
fn archived_taker_keeps_fees_and_consumed_opportunity_on_both_finality_paths() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 4500);
    s.paused = false;
    s.place(Spec {
        id: 1,
        market: 1,
        leg: Leg::Up,
        kind: Kind::Fok,
        price_pips: 4500,
        qty_micros: 10_000_000,
        ready_ms: s.now,
        expires_ms: 1_300_000,
    })
    .unwrap();
    assert_eq!((s.rows[0].cash, s.rows[0].fee), (4_500_000, 158_400));
    while s.execution.orders().len() < 256 {
        terminal(&mut s);
    }
    apply(&mut s, 1_000_000, Input::Pause);
    assert!(s.retired(1));
    for reversed in [false, true] {
        let mut settled = s.clone();
        let input = Input::Finality {
            execution: 1,
            reversed,
        };
        apply(&mut settled, 1_000_001, input.clone());
        apply(&mut settled, 1_000_002, input);
        let cash = if reversed { 10_000_000 } else { 5_341_600 };
        assert_eq!(settled.execution.book().settled_cash().micros(), cash);
        assert_eq!(settled.execution.book().cash().unwrap().micros(), cash);
        assert_eq!(
            settled.execution.book().cash_fees().micros(),
            if reversed { 0 } else { 158_400 }
        );
        assert_eq!(
            settled
                .execution
                .book()
                .ledger(settled.market(1).unwrap().token(Leg::Up).unwrap())
                .unwrap()
                .available_shares()
                .unwrap()
                .micros(),
            if reversed { 0 } else { 10_000_000 }
        );
        assert!(settled.venue(1, Leg::Up).unwrap().taken);
        assert_eq!(settled.rows.len(), 1);
    }
}

#[test]
fn archived_fill_finality_reversal_and_replay_preserve_account_identity() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    apply(&mut s, 1_000_000, Input::Resume);
    apply(
        &mut s,
        1_000_250,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_000_250,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(&mut s, 1_000_250, Input::Pause);
    assert_eq!(
        (s.rows.len(), s.rows[0].order, s.rows[0].cash),
        (1, 1, 4_000_000)
    );
    // Build terminal history without changing the original execution or cash.
    s.paused = false;
    while s.execution.orders().len() < 256 {
        terminal(&mut s);
    }
    let before = s.clone();
    let r = apply(&mut s, 1_000_250, Input::Pause);
    assert_eq!(r.paired_event, 2);
    assert_eq!(r.retirement.as_ref().unwrap().orders.len(), 192);
    assert!(!s.execution.orders().contains_key(&1));
    assert_eq!(s.rows, before.rows);
    assert_eq!(s.execution.book().cash().unwrap().micros(), 6_000_000);
    assert_eq!(s.execution.book().settled_cash().micros(), 10_000_000);
    for resim in [false, true] {
        let mut recovered = before.clone();
        recovered.replay(&r, resim).unwrap();
        assert_eq!(recovered.digest().unwrap(), s.digest().unwrap());
    }
    let mut finalized = s.clone();
    apply(
        &mut finalized,
        1_000_251,
        Input::Finality {
            execution: 1,
            reversed: false,
        },
    );
    assert_eq!(
        finalized.execution.book().settled_cash().micros(),
        6_000_000
    );
    let invalid_finality = Event {
        sequence: finalized.sequence + 1,
        at_ms: 1_000_252,
        input: Input::Finality {
            execution: 1,
            reversed: true,
        },
    };
    assert!(finalized.plan(invalid_finality).is_err());
    apply(
        &mut s,
        1_000_252,
        Input::Finality {
            execution: 1,
            reversed: true,
        },
    );
    apply(
        &mut s,
        1_000_253,
        Input::Finality {
            execution: 1,
            reversed: true,
        },
    );
    assert_eq!(s.execution.book().cash().unwrap().micros(), 10_000_000);
    assert_eq!(s.execution.book().settled_cash().micros(), 10_000_000);
    assert_eq!(
        s.execution
            .book()
            .ledger(s.market(1).unwrap().token(Leg::Up).unwrap())
            .unwrap()
            .inventory()
            .unwrap()
            .micros(),
        0
    );
    assert_eq!(s.holds().unwrap(), 0);
    assert_eq!(s.rows.len(), 1);
    assert!(s.finish(0, "unknown").is_err());
    assert!(s.finish(s.next_id, "future").is_err());
    let mut invalid = r.clone();
    invalid.retirement.as_mut().unwrap().orders.remove(0);
    assert!(before.clone().replay(&invalid, false).is_err());
    invalid = r.clone();
    invalid.paired_event = 1;
    assert!(before.clone().replay(&invalid, false).is_err());
    invalid = r.clone();
    invalid.retirement = None;
    assert!(before.clone().replay(&invalid, false).is_err());
}

#[test]
fn waiting_orders_pin_cutoff_but_live_orders_can_survive_below_it() {
    let mut c = config();
    c.cash_micros = 100_000_000;
    let mut s = seeded(c, 100_000_000_000, 4000, 6000);
    s.paused = false;
    let live = reserve(&mut s);
    s.now += 250;
    s.arrive(live).unwrap();
    while s.next_id < 200 {
        terminal(&mut s);
    }
    let waiting = reserve(&mut s);
    while s.next_id < 301 {
        terminal(&mut s);
    }
    let r = s.retirement().unwrap();
    assert_eq!(r.through, waiting - 1);
    s.retire(&r).unwrap();
    assert_eq!(s.execution.orders()[&live].phase(), Phase::Live);
    assert_eq!(s.execution.orders()[&waiting].phase(), Phase::Waiting);
    assert_eq!(s.holds().unwrap(), 816_384);
    assert_eq!(s.next_id, 301);
    s.now += 250;
    s.arrive(waiting).unwrap();
    assert_eq!(s.execution.orders()[&waiting].phase(), Phase::Live);
    s.finish(live, "old_live_cancel").unwrap();
    while s.execution.orders().len() < 256 {
        terminal(&mut s);
    }
    let r = s.retirement().unwrap();
    s.retire(&r).unwrap();
    assert!(s.retired(live));
    assert_eq!(s.execution.orders()[&waiting].phase(), Phase::Live);
}

#[test]
fn version_one_replay_does_not_invent_retirement_at_the_new_threshold() {
    let mut s = seeded(config(), 100_000_000_000, 4000, 6000);
    s.paused = false;
    while s.execution.orders().len() < 512 {
        terminal(&mut s);
    }
    let before = s.clone();
    let event = Event {
        sequence: s.sequence + 1,
        at_ms: s.now,
        input: Input::Pause,
    };
    s.ingest(&event).unwrap();
    let r = Record {
        paired_event: 1,
        archive: None,
        retirement: None,
        parameters_sha256: None,
        input: event,
        decisions: s.decide().unwrap(),
        executions: vec![],
        after: s.digest().unwrap(),
    };
    let old_bytes = serde_json::to_vec(&r).unwrap();
    assert!(!String::from_utf8(old_bytes.clone())
        .unwrap()
        .contains("retirement"));
    for resim in [false, true] {
        let mut recovered = before.clone();
        recovered
            .replay(&serde_json::from_slice(&old_bytes).unwrap(), resim)
            .unwrap();
        assert_eq!(recovered.execution.orders().len(), 512);
        assert!(recovered.retention.is_none());
        let at = recovered.now;
        apply(&mut recovered, at, Input::Clock);
        assert_eq!(recovered.execution.orders().len(), 0);
        assert_eq!(recovered.next_id, 513);
    }
}

#[test]
fn full_resident_map_reclaims_recent_terminals_before_refusing_new_orders() {
    let mut c = config();
    c.cash_micros = 1_000_000_000;
    c.params.market_cost_micros = 1_000_000_000;
    c.params.total_cost_micros = 1_000_000_000;
    c.params.market_net_micros = 1_000_000_000;
    c.params.total_net_micros = 1_000_000_000;
    let mut s = seeded(c, 100_000_000_000, 4000, 6000);
    s.paused = false;
    for _ in 0..64 {
        terminal(&mut s);
    }
    for _ in 64..512 {
        reserve(&mut s);
    }
    let holds = s.holds().unwrap();
    let r = s.retirement().unwrap();
    assert_eq!(r.through, 64);
    assert_eq!(r.orders.len(), 64);
    s.retire(&r).unwrap();
    assert_eq!(s.execution.orders().len(), 448);
    assert_eq!(s.holds().unwrap(), holds);
    assert_eq!(reserve(&mut s), 513);
}
