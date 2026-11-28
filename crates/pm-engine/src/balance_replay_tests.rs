//! Explicit recorded clocks exercise long outages without sleeping or giving
//! the production CLI an environment-variable time override.
use super::*;

pub(super) fn bind(engine: &mut Engine, at: u64) {
    let rpc =
        pm_venue::BalanceRpc::new(&["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()])
            .unwrap();
    engine
        .record_balances(BalanceEvent::Bind {
            at,
            binding: rpc.binding().clone(),
        })
        .unwrap();
}
pub(in crate::engine) fn round(engine: &Engine, at: u64, height: u64) -> BalanceEvent {
    let tracking = engine.account.primary.balances.as_ref().unwrap();
    let mut observations = Vec::new();
    let block = json!({"height":height,"hash":([3;32].to_vec()),"timestamp":at});
    for provider in tracking.binding.providers {
        for (id, selected) in [
            (1, json!({"value":"Chain","chain_id":137})),
            (2, json!({"value":"Block","block":block})),
            (3, json!({"value":"Block","block":block})),
            (4, json!({"value":"Amount","micros":10_000_000})),
            (5, json!({"value":"Amount","micros":0})),
        ] {
            observations.push(json!({"provider":provider,"id":id,"proof":{"length":100,"sha256":([1;32].to_vec())},"selected":selected}));
        }
    }
    BalanceEvent::Round { at,elapsed_ms:10,evidence:Box::new(serde_json::from_value(json!({
        "maker":engine.account.identity.maker,"token":pm_types::InstrumentId::from_decimal_str("1234").unwrap().bytes(),
        "observations":observations,"interrupted":null
    })).unwrap()) }
}
fn state(engine: &Engine) -> serde_json::Value {
    serde_json::from_str(&engine.account.summary(false).unwrap()).unwrap()
}
#[test]
fn immutable_account_rejects_another_ledgers_provider_binding() {
    for protocol in [2, 3] {
        let (_dir, mut engine, _) =
            private_prepared_with_protocol(pm_venue::WalletSigner::Owner, protocol);
        let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
        let wrong = if protocol == 2 {
            pm_venue::PositionLedger::PositionManager
        } else {
            pm_venue::PositionLedger::Ctf
        };
        assert!(engine
            .record_balances(BalanceEvent::Bind {
                at: 1000,
                binding: pm_venue::BalanceRpc::for_positions(&providers, wrong)
                    .unwrap()
                    .binding()
                    .clone()
            })
            .is_err());
        assert!(engine.account.primary.balances.is_none());
    }
}

#[test]
fn prolonged_pause_survives_replay_and_requires_recorded_operator_reference() {
    let (dir, mut engine, _) = private_prepared();
    let now = 1_602u64;
    let old = now.checked_sub(602).unwrap();
    bind(&mut engine, old);
    engine.record_balances(round(&engine, old, 100)).unwrap();
    engine
        .record_balances(round(&engine, old.checked_add(1).unwrap(), 101))
        .unwrap();
    assert_eq!(state(&engine)["balances"]["gate"], "Open");
    engine
        .record_balances(BalanceEvent::Tick { at: now })
        .unwrap();
    assert_eq!(state(&engine)["balances"]["gate"], "Paused");
    assert!(engine
        .record_balances(BalanceEvent::Resume {
            at: now,
            approval: "OPS-123".into()
        })
        .is_err());
    engine.record_balances(round(&engine, now, 102)).unwrap();
    assert!(engine
        .record_balances(BalanceEvent::Resume {
            at: now,
            approval: "OPS-123".into()
        })
        .is_err());
    engine.record_balances(round(&engine, now, 103)).unwrap();
    assert_eq!(state(&engine)["balances"]["gate"], "Paused");
    let paused = state(&engine);
    drop(engine);
    let mut engine = Engine::load(&dir.0).unwrap();
    assert_eq!(state(&engine), paused);
    assert!(engine
        .record_balances(BalanceEvent::Resume {
            at: now,
            approval: " ".into()
        })
        .is_err());
    engine
        .record_balances(BalanceEvent::Resume {
            at: now,
            approval: "OPS-123".into(),
        })
        .unwrap();
    assert_eq!(state(&engine)["balances"]["gate"], "Open");
    let resumed = state(&engine);
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), resumed);
}
#[test]
fn replay_recomputes_balance_decision_and_rejects_record_substitution() {
    for fault in [
        "gate", "expected", "wallet", "provider", "binding", "unknown",
    ] {
        let (dir, mut engine, _) = private_prepared();
        bind(&mut engine, 1_000);
        let record = engine
            .account
            .plan_balances(round(&engine, 1_001, 100))
            .unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        match fault {
            "gate" => value["decision"]["state"]["gate"] = json!("Open"),
            "expected" => value["decision"]["compared"]["cash_micros"] = json!(1),
            "wallet" => value["balance"]["evidence"]["maker"] = json!([9; 20].to_vec()),
            "provider" => {
                value["balance"]["evidence"]["observations"][0]["provider"] =
                    json!([9; 32].to_vec())
            }
            "binding" => {
                value["balance"] = serde_json::to_value(BalanceEvent::Bind {
                    at: 1_001,
                    binding: engine
                        .account
                        .primary
                        .balances
                        .as_ref()
                        .unwrap()
                        .binding
                        .clone(),
                })
                .unwrap()
            }
            _ => value["unknown"] = json!(true),
        }
        append(&mut engine.writer, 13, &value).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "accepted {fault}");
    }
}
#[test]
fn provisional_income_is_not_funds_and_unanchored_final_execution_holds_immediately() {
    let (dir, mut engine, _) = private_prepared();
    bind(&mut engine, 1_000);
    engine.record_balances(round(&engine, 1_000, 100)).unwrap();
    engine.record_balances(round(&engine, 1_001, 101)).unwrap();
    let hash = engine.account.execution.orders()[&1].hash;
    let mut value: serde_json::Value = serde_json::from_slice(&raw(hash).body).unwrap();
    value["status"] = json!("provisional");
    engine
        .import_raw_execution(RawExecution::new(serde_json::to_vec(&value).unwrap()).unwrap())
        .unwrap();
    let provisional = state(&engine);
    assert_eq!(provisional["cash_micros"], 8_000_000);
    assert_eq!(provisional["inventory_micros"], 5_000_000);
    assert_eq!(provisional["available_cash_micros"], 8_000_000);
    assert_eq!(provisional["available_shares_micros"], 0);
    assert_eq!(provisional["funds_qualified"], true);
    engine.record_balances(round(&engine, 1_002, 102)).unwrap();
    assert_eq!(
        state(&engine)["balances"]["expected"],
        json!({"cash_micros":10_000_000,"share_micros":0})
    );
    value["status"] = json!("final");
    engine
        .import_raw_execution(RawExecution::new(serde_json::to_vec(&value).unwrap()).unwrap())
        .unwrap();
    let held = state(&engine);
    assert_eq!(held["funds_qualified"], false);
    assert_eq!(held["available_cash_micros"], 0);
    assert_eq!(held["alarm"], true);
    assert!(engine.account.spendable().is_err());
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), held);
}
#[test]
fn clock_rollback_is_durable_and_does_not_advance_sample() {
    let (dir, mut engine, _) = private_prepared();
    bind(&mut engine, 1_000);
    engine.record_balances(round(&engine, 1_001, 100)).unwrap();
    engine.record_balances(round(&engine, 1_002, 101)).unwrap();
    engine
        .record_balances(BalanceEvent::Tick { at: 999 })
        .unwrap();
    let held = state(&engine);
    assert_eq!(held["balances"]["gate"], "Paused");
    assert_eq!(held["balances"]["fault"], "Clock");
    assert_eq!(held["balances"]["as_of"], 1_002);
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), held);
}

#[test]
fn balance_v1_golden_records_fold_without_network_or_current_clock() {
    let (dir, mut engine, _) = private_prepared();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/balances_v1.json")).unwrap();
    assert_eq!(fixture["schema"], 1);
    for (i, value) in fixture["records"].as_array().unwrap().iter().enumerate() {
        let record: BalanceRecord = serde_json::from_value(value.clone()).unwrap();
        engine.account.apply_balances(&record).unwrap();
        append(&mut engine.writer, 13, &record).unwrap();
        commit(&mut engine.writer).unwrap();
        assert_eq!(state(&engine)["balances"], value["decision"]["state"]);
        assert_eq!(state(&engine)["funds_qualified"], i == 2);
    }
    let expected = state(&engine);
    assert_eq!(expected["available_cash_micros"], 7_800_000);
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), expected);
}

#[test]
fn over_budget_rounds_remain_durable_faults_even_after_scheduler_suspend() {
    let (dir, mut engine, _) = private_prepared();
    bind(&mut engine, 1_000);
    engine.record_balances(round(&engine, 1_000, 100)).unwrap();
    engine.record_balances(round(&engine, 1_001, 101)).unwrap();
    for (at, elapsed) in [(1_002, 8_001), (1_602, 601_000)] {
        let mut event = round(&engine, at, 102);
        if let BalanceEvent::Round { elapsed_ms, .. } = &mut event {
            *elapsed_ms = elapsed;
        }
        engine.record_balances(event).unwrap();
        let result = state(&engine);
        assert_eq!(result["balances"]["rpc_fault"], "Deadline");
        assert_eq!(result["balances"]["last"]["observed_at"], 1_001);
        assert_eq!(
            result["balances"]["gate"],
            if at == 1_002 { "Open" } else { "Paused" }
        );
    }
    let expected = state(&engine);
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), expected);
}
