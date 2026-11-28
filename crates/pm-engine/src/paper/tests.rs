//! Monetary/race counterexamples using explicit time and public raw schemas.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{
    config::{Config, Model},
    state::{Event, Input, State},
};
use pm_feeds::StreamEvent;
use serde_json::{json, Value};
fn config() -> Config {
    serde_json::from_value(json!({"paper_version":1,"parser_version":2,"token":"1234",
        "source":{"version":1,"endpoint":"ws://127.0.0.1:1234/ws/market","condition_id":format!("0x{}",hex::encode([3;32]))},
        "model":"optimistic","cash_micros":100_000_000,"shares_micros":0,"tick_pips":100,
        "market_end_ms":100_000,"book_max_age_ms":60_000,"submit_latency_ms":0,"cancel_latency_ms":100,
        "settlement_delay_ms":1000,"maker_fee_bps":100,"taker_fee_bps":200,"late_window_ms":1000,
        "profitable_rollback_bps":10000,"unprofitable_rollback_bps":0,"seed":5})).unwrap()
}
fn apply(s: &mut State, t: u64, input: Input) {
    let mut next = s.clone();
    next.fold(&Event { at_ms: t, input }).unwrap();
    *s = next;
}
fn frame(s: &mut State, t: u64, value: Value) {
    let sequence = s.book.summary().unwrap().sequence + 1;
    apply(
        s,
        t,
        Input::Market {
            event: StreamEvent::Frame {
                generation: 1,
                sequence,
                received_ns: t * 1_000_000,
                text: value.to_string(),
            },
            age_ms: 0,
        },
    );
}
fn snapshot(t: u64) -> Value {
    json!({"event_type":"book","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1234","timestamp":t.to_string(),
    "bids":[{"price":"0.4","size":"3"}],"asks":[{"price":"0.5","size":"20"}]})
}
fn trade(t: u64, q: &str) -> Value {
    json!({"event_type":"last_trade_price","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1234","timestamp":t.to_string(),"price":"0.4","side":"SELL","size":q})
}
fn ctl(s: &mut State, t: u64, action: pm_ctl::Action) {
    apply(
        s,
        t,
        Input::Control {
            uid: 1,
            request: pm_ctl::Request {
                version: 1,
                session: s.runtime.as_ref().unwrap().session,
                request_id: format!("r{t}"),
                action,
            },
        },
    );
}
fn setup(c: Config) -> State {
    let mut s = State::new(c).unwrap();
    apply(&mut s, 10_000, Input::Start { uid: 1 });
    apply(
        &mut s,
        10_000,
        Input::Link {
            generation: 1,
            online: true,
        },
    );
    apply(
        &mut s,
        10_000,
        Input::Market {
            event: StreamEvent::Connected { generation: 1 },
            age_ms: 0,
        },
    );
    frame(&mut s, 10_000, snapshot(10_000));
    ctl(
        &mut s,
        10_000,
        pm_ctl::Action::Resume {
            approval: "test".into(),
        },
    );
    s
}
fn order(id: u64, side: &str, price: &str, qty: &str) -> pm_ctl::Action {
    pm_ctl::Action::Place {
        input: json!({"id":id,"token":"1234","side":side,"price":price,"size":qty,"cash_budget":null,"kind":"GTD","expiration":100,"post_only":false}),
    }
}
#[test]
fn maker_instruction_survives_latency_and_refuses_marketable_arrival() {
    for side in ["BUY", "SELL"] {
        for kind in ["FAK", "FOK"] {
            let input: super::config::OrderInput = serde_json::from_value(json!({
                "id":1,"token":"1234","side":side,"price":"0.4","size":"1",
                "kind":kind,"expiration":0,"post_only":true
            }))
            .unwrap();
            assert!(input.submission(&config(), 100).is_err());
        }
    }
    for post_only in [true, false] {
        let mut c = config();
        c.submit_latency_ms = 50;
        let mut s = setup(c);
        let mut action = order(1, "BUY", "0.4", "1");
        if let pm_ctl::Action::Place { input } = &mut action {
            input["post_only"] = json!(post_only);
        }
        ctl(&mut s, 10_000, action);
        let mut moved = snapshot(10_020);
        moved["bids"] = json!([{"price":"0.3","size":"3"}]);
        moved["asks"] = json!([{"price":"0.4","size":"20"}]);
        frame(&mut s, 10_020, moved);
        apply(&mut s, 10_050, Input::Clock);
        if post_only {
            assert_eq!(s.execution.orders()[&1].phase(), "rejected");
            assert_eq!(s.execution.orders()[&1].reason.as_deref(), Some("PostOnly"));
            assert!(s.executions.is_empty());
            assert_eq!(s.balances().unwrap()["reserved_cash"], 0);
        } else {
            assert_eq!(s.executions.len(), 1);
        }
    }
}
#[test]
fn manual_paper_rejects_paired_parameter_authority() {
    let s = setup(config());
    for action in [
        pm_ctl::Action::PairedParameters,
        pm_ctl::Action::PairedConfigure {
            expected: "ab".repeat(32),
            document: "{}".into(),
        },
    ] {
        let mut copy = s.clone();
        assert!(copy
            .fold(&Event {
                at_ms: 10_000,
                input: Input::Control {
                    uid: 1,
                    request: pm_ctl::Request {
                        version: 1,
                        session: 1,
                        request_id: "paired-unsupported".into(),
                        action
                    },
                }
            })
            .is_err());
    }
}
#[test]
fn provisional_incoming_inventory_cannot_fund_sell_and_cumulative_fees_do_not_repeat() {
    let mut s = setup(config());
    ctl(&mut s, 10_000, order(1, "BUY", "0.4", "1"));
    frame(&mut s, 10_100, trade(10_100, "0.5"));
    frame(&mut s, 10_200, trade(10_200, "0.5"));
    assert_eq!(s.executions.len(), 2);
    assert_eq!(
        s.execution.orders()[&1].core().risk().totals().cash_fees,
        4000
    );
    let b = s.balances().unwrap();
    assert_eq!(b["exposure_cash"], 99_596_000);
    assert_eq!(b["available_shares"], 0);
    ctl(&mut s, 10_300, order(2, "SELL", "0.6", "1"));
    assert_eq!(
        s.execution.orders()[&2].reason.as_deref(),
        Some("insufficient-funds")
    );
    apply(&mut s, 11_200, Input::Clock);
    assert_eq!(s.balances().unwrap()["available_shares"], 1_000_000);
    ctl(&mut s, 11_200, order(3, "SELL", "0.6", "1"));
    assert_eq!(s.execution.orders()[&3].phase(), "active");
}
#[test]
fn latency_cancel_race_gap_and_restart_release_only_unmatched_reservations() {
    let mut c = config();
    c.submit_latency_ms = 50;
    let mut s = setup(c);
    ctl(&mut s, 10_000, order(1, "BUY", "0.4", "2"));
    ctl(&mut s, 10_010, pm_ctl::Action::Cancel { id: 1 });
    frame(&mut s, 10_060, trade(10_060, "1"));
    assert_eq!(s.executions.len(), 1);
    frame(&mut s, 10_110, trade(10_110, "2"));
    assert_eq!(s.executions.len(), 1);
    assert_eq!(s.execution.orders()[&1].phase(), "finished");
    ctl(&mut s, 10_120, order(2, "BUY", "0.4", "1"));
    apply(
        &mut s,
        10_121,
        Input::Link {
            generation: 1,
            online: false,
        },
    );
    assert_eq!(s.execution.orders()[&2].phase(), "finished");
    assert_eq!(s.balances().unwrap()["reserved_cash"], 0);
    apply(&mut s, 10_130, Input::Start { uid: 1 });
    assert!(s.runtime.as_ref().unwrap().paused);
    assert!(!s.fresh());
    assert_eq!(s.executions.len(), 1);
    assert_eq!(s.balances().unwrap()["available_cash"], 99_596_000);
}
#[test]
fn expiry_does_not_create_retrospective_arrival_and_resolution_reverses_once() {
    let mut c = config();
    c.submit_latency_ms = 50;
    c.market_end_ms = 10_100;
    c.late_window_ms = 1000;
    let mut s = setup(c);
    ctl(&mut s, 10_000, order(1, "BUY", "0.5", "1"));
    apply(&mut s, 10_200, Input::Clock);
    assert!(s.executions.is_empty());
    let mut c = config();
    c.market_end_ms = 10_500;
    c.late_window_ms = 1000;
    let mut s = setup(c);
    ctl(&mut s, 10_000, order(1, "BUY", "0.5", "1"));
    assert!(s.executions[0].late);
    apply(&mut s, 11_000, Input::Clock);
    assert_eq!(s.executions[0].status, "provisional");
    ctl(
        &mut s,
        11_001,
        pm_ctl::Action::PaperResolve {
            payout_pips: 10000,
            reference: "fixture".into(),
        },
    );
    assert_eq!(s.executions[0].status, "reversed");
    assert_eq!(s.balances().unwrap()["settled_cash"], 100_000_000);
    let before = s.balances().unwrap();
    apply(&mut s, 12_000, Input::Clock);
    assert_eq!(s.balances().unwrap(), before);
}
#[test]
fn outcome_conditioning_is_model_input_and_not_an_exchange_fee_default() {
    for payout in [0, 10000] {
        let mut c = config();
        c.model = Model::Conservative;
        c.market_end_ms = 10_500;
        c.late_window_ms = 1000;
        let mut s = setup(c);
        ctl(&mut s, 10_000, order(1, "BUY", "0.5", "1"));
        ctl(
            &mut s,
            11_000,
            pm_ctl::Action::PaperResolve {
                payout_pips: payout,
                reference: "fixture".into(),
            },
        );
        assert_eq!(
            s.executions[0].status,
            if payout == 0 { "final" } else { "reversed" }
        );
    }
    let mut raw = serde_json::to_value(config()).unwrap();
    raw["private_key"] = json!("must-reject");
    assert!(serde_json::from_value::<Config>(raw).is_err());
}
#[test]
fn an_invalid_batch_cannot_execute_a_due_taker_using_the_previous_book() {
    let mut c = config();
    c.submit_latency_ms = 50;
    let mut s = setup(c);
    ctl(&mut s, 10_000, order(1, "BUY", "0.5", "1"));
    frame(
        &mut s,
        10_100,
        json!([snapshot(10_100),{"event_type":"unknown"}]),
    );
    assert!(s.executions.is_empty());
    assert_eq!(s.execution.orders()[&1].phase(), "finished");
    assert!(!s.fresh());
}
#[test]
fn retained_decimal_text_is_bounded_even_when_redundant_zeroes_parse_exactly() {
    let c = config();
    let mut v = match order(1, "BUY", "0.4", "1") {
        pm_ctl::Action::Place { input } => input,
        _ => return,
    };
    v["price"] = json!(format!("0.4{}", "0".repeat(1000)));
    let input: super::config::OrderInput = serde_json::from_value(v).unwrap();
    assert!(input.intent(&c, 100).is_err());
}
#[test]
fn equal_arrival_times_preserve_receive_order_instead_of_sorting_caller_ids() {
    let mut c = config();
    c.submit_latency_ms = 50;
    let mut s = setup(c);
    ctl(&mut s, 10_000, order(10, "BUY", "0.4", "2"));
    ctl(&mut s, 10_000, order(1, "BUY", "0.4", "2"));
    frame(&mut s, 10_060, trade(10_060, "1"));
    assert_eq!(s.executions.len(), 1);
    assert_eq!(s.executions[0].order, 10);
    assert_eq!(s.execution.orders()[&1].core().risk().totals().gross, 0);
}
