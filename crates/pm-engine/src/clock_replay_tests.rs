//! Explicit measurements, without consulting the current clock during replay.
use super::*;
use crate::clocks::{Event, Record};
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap()
}
#[test]
fn golden_clock_decisions_replay_but_never_restore_a_runtime_lease() {
    let (dir, mut engine, _) = private_prepared();
    for value in fixture()["records"].as_array().unwrap() {
        let record: Record = serde_json::from_value(value.clone()).unwrap();
        engine.account.apply_clock(&record).unwrap();
        append(&mut engine.writer, 13, &record).unwrap();
        commit(&mut engine.writer).unwrap();
        let expected = engine.account.summary(false).unwrap();
        let expected_ready = value["decision"]["fault"].is_null();
        assert_eq!(engine.account.clock_ready(), expected_ready);
        assert_eq!(engine.account.spendable().is_ok(), expected_ready);
        drop(engine);
        engine = Engine::load(&dir.0).unwrap();
        assert_eq!(engine.account.summary(false).unwrap(), expected);
        assert!(engine.time_lease.is_none());
    }
}
#[test]
fn begin_invalidates_old_success_and_reused_rounds_cannot_reopen() {
    let (_dir, mut engine, _) = private_prepared();
    let data = fixture();
    for row in data["records"].as_array().unwrap().iter().take(3) {
        engine
            .record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
            .unwrap();
    }
    assert!(engine.account.clock_ready());
    engine
        .record_clock(Event::Begin {
            generation: 2,
            at_ns: 1001000000000,
        })
        .unwrap();
    assert!(!engine.account.clock_ready());
    assert!(engine
        .record_clock(serde_json::from_value(data["records"][2]["clock"].clone()).unwrap())
        .is_err());
}
#[test]
fn changed_context_policy_projection_or_decision_is_not_valid_replay() {
    for mutation in [
        "decision",
        "origin",
        "policy",
        "seconds",
        "generation",
        "extra",
    ] {
        let (dir, mut engine, _) = private_prepared();
        let mut data = fixture();
        match mutation {
            "decision" => data["records"][2]["decision"]["fault"] = json!("Pending"),
            "origin" => {
                data["records"][0]["clock"]["binding"]["origin"] = json!("http://127.0.0.1:8")
            }
            "policy" => data["records"][0]["clock"]["binding"]["version"] = json!(2),
            "seconds" => data["records"][2]["clock"]["observation"]["seconds"] = json!(2000),
            "generation" => data["records"][2]["clock"]["generation"] = json!(2),
            _ => data["records"][2]["clock"]["extra"] = json!(true),
        }
        for row in data["records"].as_array().unwrap().iter().take(3) {
            append(&mut engine.writer, 13, row).unwrap();
            commit(&mut engine.writer).unwrap();
        }
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "{mutation}");
    }
}
