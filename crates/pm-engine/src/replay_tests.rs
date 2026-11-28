//! Record framing alone cannot authorize money: replay binds the derived fact
//! to raw input and prior state. Legacy records also omit today's default fields.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn prepared(version: u8) -> (Directory, Engine, [u8; 32]) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-engine-replay-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let mut engine = Engine::initialize(
        &dir.0,
        Opening {
            identity: None,
            version,
            cash: 10_000_000,
            token: "1234".into(),
            tick: "0.01".into(),
        },
    )
    .unwrap();
    // Preserve the old serialized schema: neither fee-cap field is present.
    let value = json!({"id":1,"token":"1234","side":"BUY","price":"0.44","size":"5","order_type":"GTD","expiration":2000000000,"salt":1,"timestamp_ms":1700000000000u64});
    let input: Input = serde_json::from_value(value.clone()).unwrap();
    let reservation = engine.account.reserve(&input).unwrap();
    let (body, hash, sig) = wire::build(&input).unwrap();
    let order =
        Prepared::from_intent(input.intent().unwrap(), &reservation, body, hash, sig).unwrap();
    append(&mut engine.writer, 1, &value).unwrap();
    append(&mut engine.writer, 2, &1u64).unwrap();
    engine
        .writer
        .append_prepared(0, 0, order, &reservation)
        .unwrap();
    commit(&mut engine.writer).unwrap();
    engine.account.prepared(input, hash).unwrap();
    (dir, engine, hash)
}
fn raw(hash: [u8; 32]) -> RawExecution {
    RawExecution::new(
        serde_json::to_vec(&json!({
            "id":1,"order_hash":format!("0x{}", hex::encode(hash)),"trade_id":"execution-1",
            "token":"1234","side":"BUY","collateral_micros":2_000_000,
            "quantity_micros":5_000_000,"cash_fee_micros":0,"share_fee_micros":0,
            "status":"final","source":"direct","evidence_id":"receipt-1"
        }))
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn replay_refuses_missing_identity_and_identity_injection_into_legacy_versions() {
    for version in [1, 2, 3] {
        let dir = Directory(std::env::temp_dir().join(format!(
            "pm-engine-identity-replay-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        fs::create_dir(&dir.0).unwrap();
        let (mut writer, _) = Writer::open_live(&dir.0, 1, LiveBound::Fresh).unwrap();
        let mut opening = json!({"version":version,"cash":10000000,"token":"1234","tick":"0.01"});
        if version < 3 {
            opening["identity"] =
                serde_json::to_value(crate::identity::Identity::legacy().unwrap()).unwrap();
        }
        append(&mut writer, 515, &opening).unwrap();
        commit(&mut writer).unwrap();
        drop(writer);
        assert!(Engine::load(&dir.0).is_err());
    }
}

#[test]
fn replay_rejects_forged_missing_or_duplicate_execution_decisions() {
    for fault in ["counters", "effect", "unbound", "duplicate", "digest"] {
        let (dir, mut engine, hash) = prepared(2);
        let mut raw = raw(hash);
        if fault == "digest" {
            raw.sha256 = [0; 32];
        }
        let seq = if fault == "unbound" {
            999
        } else {
            let seq = append(&mut engine.writer, 13, &raw).unwrap();
            commit(&mut engine.writer).unwrap();
            seq
        };
        if fault != "digest" {
            let mut decision = engine.account.plan_execution(seq, &raw).unwrap();
            if fault == "counters" {
                decision.counters.net = 9_000_000;
            }
            if fault == "effect" {
                decision.outcome = "unchanged".into();
            }
            append(&mut engine.writer, 7, &decision).unwrap();
            if fault == "duplicate" {
                append(&mut engine.writer, 7, &decision).unwrap();
            }
            commit(&mut engine.writer).unwrap();
        }
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "{fault}");
    }
}

#[test]
fn old_serialized_fields_and_limit_price_facts_replay_without_migration() {
    let (dir, mut engine, hash) = prepared(1);
    let reply = Reply {
        id: 1,
        method: "GET".into(),
        status: 200,
        error: None,
        body: serde_json::to_vec(&json!({
            "id":format!("0x{}",hex::encode(hash)),"status":"CANCELED","asset_id":"1234",
            "side":"BUY","price":"0.44","original_size":"5","size_matched":"2.5",
            "expiration":"2000000000","owner":wire::OWNER,
            "maker_address":format!("0x{}",hex::encode(wire::signer().unwrap().address().unwrap())),
            "order_type":"GTD"
        }))
        .unwrap(),
    };
    let seq = append(&mut engine.writer, 4, &reply).unwrap();
    let observation = wire::classify(seq, &reply, engine.account.orders.get(&1).unwrap());
    assert_eq!(observation.state, "Canceled");
    let mut value = serde_json::to_value(observation).unwrap();
    value.as_object_mut().unwrap().remove("definitive");
    append(&mut engine.writer, 7, &value).unwrap();
    commit(&mut engine.writer).unwrap();
    drop(engine);
    let recovered = Engine::load(&dir.0).unwrap();
    assert_eq!(recovered.account.opening.version, 1);
    assert_eq!(
        recovered.account.available().unwrap(),
        (8_900_000, 2_500_000)
    );
    assert!(recovered.account.executions.is_empty());
    assert!(!recovered.account.financial_pending());
}

#[test]
fn receipt_raw_bytes_are_bound_to_the_generated_execution_during_replay() {
    for fault in ["amount", "extra-field"] {
        let (dir, mut engine, hash) = prepared(2);
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/ctf_v2_receipts.json")).unwrap();
        let mut proof: pm_venue::ReceiptEvidence =
            serde_json::from_value(fixture["buy"].clone()).unwrap();
        for reading in &mut proof.readings {
            let mut receipt: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
            for log in receipt["result"]["logs"].as_array_mut().unwrap() {
                log["topics"][1] = json!(format!("0x{}", hex::encode(hash)));
                log["topics"][2] = json!(format!(
                    "0x{}{}",
                    "00".repeat(12),
                    hex::encode(wire::signer().unwrap().address().unwrap())
                ));
            }
            reading.receipt = receipt.to_string();
        }
        let input = engine.account.receipt_input(1, &proof).unwrap();
        let mut raw = RawExecution::new(serde_json::to_vec(&input).unwrap()).unwrap();
        for reading in &mut proof.readings {
            let mut receipt: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
            if fault == "amount" {
                receipt["result"]["logs"]
                    .as_array_mut()
                    .unwrap()
                    .truncate(1);
            } else {
                receipt["result"]["additional_observer_field"] = json!("changed");
            }
            reading.receipt = receipt.to_string();
        }
        raw.receipt = Some(Box::new(proof));
        append(&mut engine.writer, 13, &raw).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "{fault}");
    }
}
