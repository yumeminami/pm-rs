//! Explicit times and durable event prefixes; no current clock in replay.
use super::*;
use crate::authorizations::Event as Auth;

fn ready() -> (Directory, Engine) {
    let (dir, mut engine, _) = private_prepared();
    balance_replay::bind(&mut engine, 1000);
    engine
        .record_balances(balance_replay::round(&engine, 1000, 100))
        .unwrap();
    engine
        .record_balances(balance_replay::round(&engine, 1001, 101))
        .unwrap();
    let rpc = pm_venue::AuthorizationRpc::new(&[
        "http://127.0.0.1:1".into(),
        "http://127.0.0.1:2".into(),
    ])
    .unwrap();
    engine
        .record_authorizations(Auth::Bind {
            at: 1001,
            binding: rpc.binding().clone(),
        })
        .unwrap();
    (dir, engine)
}
fn begin(engine: &mut Engine, at: u64) -> pm_venue::AuthorizationContext {
    let context = engine.account.authorization_context().unwrap();
    engine
        .record_authorizations(Auth::Begin { at, context })
        .unwrap();
    context
}
fn round(
    engine: &Engine,
    context: pm_venue::AuthorizationContext,
    at: u64,
    allowance: u64,
) -> Auth {
    let binding = &engine.account.authorizations.as_ref().unwrap().binding;
    let mut observations = Vec::new();
    for provider in binding.balances.providers {
        for (id, selected) in [
            (1, json!({"value":"Chain","chain_id":137})),
            (
                4,
                json!({"value":"Word","word":pm_sign::word(&allowance.to_be_bytes()).unwrap()}),
            ),
            (
                5,
                json!({"value":"Word","word":pm_sign::word(&[1]).unwrap()}),
            ),
        ] {
            observations.push(json!({"provider":provider,"id":id,"proof":{"length":100,"sha256":([1;32].to_vec())},"selected":selected}));
        }
    }
    let challenge = pm_venue::ChallengeReceipt {
        context,
        digest: context.digest().unwrap(),
        signature_len: 65,
        signature_sha256: [1; 32],
    };
    Auth::Round {
        at,
        elapsed_ms: 10,
        evidence: Box::new(
            serde_json::from_value(
                json!({"challenge":challenge,"observations":observations,"interrupted":null}),
            )
            .unwrap(),
        ),
    }
}
fn state(engine: &Engine) -> serde_json::Value {
    serde_json::from_str(&engine.account.summary(false).unwrap()).unwrap()
}
fn complete(engine: &mut Engine, at: u64, allowance: u64) {
    let context = begin(engine, at);
    engine
        .record_authorizations(round(engine, context, at, allowance))
        .unwrap();
}
#[test]
fn finite_allowance_accounts_for_existing_orders_and_expiry_is_durable() {
    let (dir, mut engine) = ready();
    assert!(engine.account.spendable().is_err());
    complete(&mut engine, 1002, 5_000_000);
    assert_eq!(engine.account.spendable().unwrap(), (2_800_000, 0));
    assert_eq!(state(&engine)["available_cash_micros"], 2_800_000);
    engine
        .record_authorizations(Auth::Tick { at: 1122 })
        .unwrap();
    assert!(engine.account.spendable().is_ok());
    engine
        .record_authorizations(Auth::Tick { at: 1123 })
        .unwrap();
    assert!(engine.account.spendable().is_err());
    let expected = state(&engine);
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), expected);
}
#[test]
fn begin_clears_success_and_a_round_cannot_be_reused() {
    let (dir, mut engine) = ready();
    complete(&mut engine, 1002, u64::MAX);
    let context = begin(&mut engine, 1003);
    assert_eq!(state(&engine)["available_cash_micros"], 0);
    drop(engine);
    let mut engine = Engine::load(&dir.0).unwrap();
    assert!(engine.account.spendable().is_err());
    engine
        .record_authorizations(round(&engine, context, 1004, 5_000_000))
        .unwrap();
    assert!(engine
        .record_authorizations(round(&engine, context, 1004, 5_000_000))
        .is_err());
    let mut foreign = context;
    foreign.generation = 99;
    begin(&mut engine, 1005);
    assert!(engine
        .record_authorizations(round(&engine, foreign, 1005, 5_000_000))
        .is_err());
}
#[test]
fn changed_balance_block_failed_rpc_and_clock_rollback_hold_immediately() {
    for failure in ["block", "rpc", "clock", "deadline"] {
        let (dir, mut engine) = ready();
        complete(&mut engine, 1002, u64::MAX);
        match failure {
            "block" => engine
                .record_balances(balance_replay::round(&engine, 1003, 102))
                .unwrap(),
            "clock" => engine
                .record_authorizations(Auth::Tick { at: 1001 })
                .unwrap(),
            _ => {
                let context = begin(&mut engine, 1003);
                let mut value =
                    serde_json::to_value(round(&engine, context, 1004, u64::MAX)).unwrap();
                if failure == "rpc" {
                    value["evidence"]["interrupted"] = json!("Unavailable");
                } else {
                    value["elapsed_ms"] = json!(8001);
                }
                engine
                    .record_authorizations(serde_json::from_value(value).unwrap())
                    .unwrap();
            }
        }
        assert!(engine.account.spendable().is_err(), "{failure}");
        let expected = state(&engine);
        drop(engine);
        assert_eq!(state(&Engine::load(&dir.0).unwrap()), expected);
    }
}
#[test]
fn replay_rejects_rewritten_gate_context_and_unknown_fields() {
    for mutation in ["gate", "context", "allowance", "provider", "extra"] {
        let (dir, mut engine) = ready();
        let context = begin(&mut engine, 1002);
        let record = engine
            .account
            .plan_authorizations(round(&engine, context, 1003, u64::MAX))
            .unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        match mutation {
            "gate" => value["decision"]["fault"] = json!("Pending"),
            "context" => {
                value["authorization"]["evidence"]["challenge"]["context"]["maker"] =
                    json!([9; 20].to_vec())
            }
            "allowance" => {
                value["decision"]["completed"]["reading"]["buy_allowance"] = json!([0; 32].to_vec())
            }
            "provider" => {
                value["authorization"]["evidence"]["observations"][0]["provider"] =
                    json!([9; 32].to_vec())
            }
            _ => value["extra"] = json!(true),
        }
        append(&mut engine.writer, 13, &value).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "{mutation}");
    }
}
#[test]
fn pending_execution_debits_consume_allowance_and_credits_cannot_replenish_it() {
    let (_dir, mut engine) = ready();
    complete(&mut engine, 1002, 5_000_000);
    let hash = engine.account.orders[&1].hash;
    let mut value: serde_json::Value = serde_json::from_slice(&raw(hash).body).unwrap();
    value["status"] = json!("provisional");
    engine
        .import_raw_execution(RawExecution::new(serde_json::to_vec(&value).unwrap()).unwrap())
        .unwrap();
    // The 2m provisional debit replaces 2.2m outstanding order risk. Its
    // five incoming shares cannot be sold before finalized receipt evidence.
    assert_eq!(engine.account.spendable().unwrap(), (3_000_000, 0));
}

#[test]
fn authorization_v1_golden_records_replay_without_keys_clock_or_rpc() {
    let (dir, mut engine, _) = private_prepared();
    let balances: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/balances_v1.json")).unwrap();
    for value in balances["records"].as_array().unwrap() {
        let record: BalanceRecord = serde_json::from_value(value.clone()).unwrap();
        engine.account.apply_balances(&record).unwrap();
        append(&mut engine.writer, 13, &record).unwrap();
        commit(&mut engine.writer).unwrap();
    }
    let auth: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/authorizations_v1.json")).unwrap();
    for value in auth["records"].as_array().unwrap() {
        let record: crate::authorizations::Record =
            serde_json::from_value(value["record"].clone()).unwrap();
        engine.account.apply_authorizations(&record).unwrap();
        append(&mut engine.writer, 13, &record).unwrap();
        commit(&mut engine.writer).unwrap();
        let expected = value["expected_cash_micros"].as_i64();
        assert_eq!(
            engine
                .account
                .authorization_budget()
                .unwrap()
                .map(|b| b.cash),
            expected
        );
    }
    let expected = state(&engine);
    drop(engine);
    assert_eq!(state(&Engine::load(&dir.0).unwrap()), expected);
}
