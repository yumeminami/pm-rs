//! Record framing alone cannot authorize money: replay binds the derived fact
//! to raw input and prior state. Legacy records also omit today's default fields.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
#[path = "authorization_replay_tests.rs"]
pub(super) mod authorization_replay;
#[path = "balance_replay_tests.rs"]
pub(super) mod balance_replay;
#[path = "budget_tests.rs"]
mod budget;
#[path = "clock_replay_tests.rs"]
mod clock_replay;
#[path = "journal_segment_tests.rs"]
mod journal_segments;
#[path = "market_replay_tests.rs"]
mod market_replay;
#[path = "post_only_tests.rs"]
mod post_only;
#[path = "redemption_tests.rs"]
pub(in crate::engine) mod redemptions;

#[path = "portfolio_tests.rs"]
pub(in crate::engine) mod portfolio;

static NEXT: AtomicU64 = AtomicU64::new(0);
pub(crate) struct Directory(pub(crate) PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub(super) fn prepared(version: u8) -> (Directory, Engine, [u8; 32]) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-engine-replay-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let mut engine = Engine::initialize(
        &dir.0,
        Opening {
            portfolio: None,
            clob: None,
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

#[test]
fn sending_two_cancels_without_lookup_keeps_risk_until_exact_order_reads() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (dir, mut engine, first_hash) = prepared(2);
    let mut second = engine.account.execution.orders()[&1].input.clone();
    second.id = 2;
    second.salt = 2;
    let reserve = engine.account.reserve(&second).unwrap();
    let (body, second_hash, sig) = wire::build(&second).unwrap();
    let record =
        Prepared::from_intent(second.intent().unwrap(), &reserve, body, second_hash, sig).unwrap();
    append(&mut engine.writer, 1, &second).unwrap();
    append(&mut engine.writer, 2, &2u64).unwrap();
    engine
        .writer
        .append_prepared(0, 0, record, &reserve)
        .unwrap();
    commit(&mut engine.writer).unwrap();
    engine.account.prepared(second, second_hash).unwrap();

    let hashes = [first_hash, second_hash];
    for (id, hash) in [1, 2].into_iter().zip(hashes) {
        engine.record_reply(Reply {
            auth: None, id, method: "POST".into(), status: 200, error: None,
            body: serde_json::to_vec(&json!({"success":true, "orderID":format!("0x{}",hex::encode(hash)), "status":"LIVE"})).unwrap(),
        }).unwrap();
    }
    let available = engine.account.available().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let route = Transport::Mock(listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for id in [1, 2] {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim_end(), "DELETE /order HTTP/1.1");
            let mut intent_seen = false;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line.trim_end().is_empty() {
                    break;
                }
                intent_seen |= line.to_ascii_lowercase().trim_end() == format!("x-pm-intent: {id}");
            }
            assert!(intent_seen);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        }
    });
    // The order under terminal-match verification cannot consume the other
    // order's cancel slot, even if cancel is requested repeatedly.
    engine.account.execution.order_mut(&2).unwrap().verify_match = true;
    for _ in 0..3 {
        assert!(!engine.send_cancel_resident(route, 2).unwrap());
    }
    assert!(engine.send_cancel_resident(route, 1).unwrap());
    engine.account.execution.order_mut(&2).unwrap().verify_match = false;
    assert!(engine.send_cancel_resident(route, 2).unwrap());
    server.join().unwrap();
    assert_eq!(engine.account.available().unwrap(), available);
    assert!(engine
        .account
        .execution
        .orders()
        .values()
        .all(|order| !order.terminal()));
    drop(engine);
    let mut replay = Engine::load(&dir.0).unwrap();
    assert_eq!(replay.account.available().unwrap(), available);
    assert!(replay
        .account
        .execution
        .orders()
        .values()
        .all(|order| !order.terminal()));
    for (id, hash) in [1, 2].into_iter().zip(hashes) {
        let matched = if id == 1 { "0" } else { "2.5" };
        replay.record_reply(Reply {
            auth: None, id, method: "GET".into(), status: 200, error: None,
            body: serde_json::to_vec(&json!({
                "id":format!("0x{}",hex::encode(hash)), "status":"CANCELED", "asset_id":"1234",
                "side":"BUY", "price":"0.44", "original_size":"5", "size_matched":matched,
                "expiration":"2000000000", "owner":wire::OWNER,
                "maker_address":format!("0x{}",hex::encode(wire::signer().unwrap().address().unwrap())),
                "order_type":"GTD"
            })).unwrap(),
        }).unwrap();
    }
    assert!(replay
        .account
        .execution
        .orders()
        .values()
        .all(|order| order.terminal()));
    assert!(replay.account.financial_pending());
    assert_eq!(replay.account.available().unwrap().0, 8_900_000);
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
fn malformed_receipt_metadata_cannot_commit_execution_money() {
    let (_dir, mut engine, hash) = prepared(2);
    let core = *engine.account.execution.orders()[&1].core();
    let available = engine.account.available().unwrap();
    let prefix = engine.account.identity.receipt_prefix();
    for transaction in [
        "unprefixed".to_string(),
        format!("{prefix}zz"),
        format!("{prefix}00"),
    ] {
        let mut decision = engine.account.plan_execution(1, &raw(hash)).unwrap();
        decision.receipt = true;
        decision.input.trade_id = transaction;
        assert!(engine.account.apply_execution(&decision).is_err());
        assert_eq!(engine.account.execution.book().trades().count(), 0);
        assert_eq!(*engine.account.execution.orders()[&1].core(), core);
        assert_eq!(engine.account.available().unwrap(), available);
        assert_eq!(engine.account.execution.orders()[&1].receipt_source, None);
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
        auth: None,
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
    let observation = wire::classify(
        seq,
        &reply,
        engine.account.execution.orders().get(&1).unwrap(),
    );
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
    assert!(recovered.account.execution.book().is_empty());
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

pub(super) fn private_prepared() -> (Directory, Engine, Reply) {
    private_prepared_with_role(pm_venue::WalletSigner::Owner)
}
fn private_prepared_with_role(role: pm_venue::WalletSigner) -> (Directory, Engine, Reply) {
    private_prepared_with_protocol(role, 2)
}
fn private_prepared_with_protocol(
    role: pm_venue::WalletSigner,
    protocol: u8,
) -> (Directory, Engine, Reply) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-private-replay-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let mut identity = crate::identity::Identity::legacy().unwrap();
    if protocol == 3 {
        identity.protocol_version = 3;
        identity.exchange = hex::decode(pm_venue::EXCHANGE_V3.trim_start_matches("0x"))
            .unwrap()
            .try_into()
            .unwrap();
    }
    if !role.is_owner() {
        identity.wallet_signer = role;
        identity.signature_type = 3;
        identity.maker = [0xab; 20];
    }
    let binding = pm_venue::ClobBinding {
        origin: "http://127.0.0.1:9".into(),
        owner_sha256: pm_codec::sha256(b"test-owner"),
    };
    let mut engine = Engine::initialize(
        &dir.0,
        Opening {
            portfolio: None,
            version: if role.is_owner() { 4 } else { 5 },
            cash: 10_000_000,
            token: "1234".into(),
            tick: "0.01".into(),
            identity: Some(identity),
            clob: Some(binding.clone()),
        },
    )
    .unwrap();
    let input:Input=serde_json::from_value(json!({"id":1,"token":"1234","side":"BUY","price":"0.44","size":"5","order_type":"GTD","expiration":2000000000,"salt":1,"timestamp_ms":1700000000000u64})).unwrap();
    let reservation = engine.account.reserve(&input).unwrap();
    let (body, hash, sig) =
        wire::build_for_owner(&input, &identity, &wire::signer().unwrap(), "test-owner").unwrap();
    let prepared = pm_journal::PrivatePrepared::from_intent(
        input.intent().unwrap(),
        &reservation,
        body,
        hash,
        sig,
    )
    .unwrap();
    let receipt = prepared.receipt().clone();
    append(&mut engine.writer, 1, &input).unwrap();
    append(&mut engine.writer, 2, &1u64).unwrap();
    let seq = engine
        .writer
        .append_private_prepared(0, 0, prepared, &reservation)
        .unwrap()
        .seq();
    commit(&mut engine.writer).unwrap();
    engine.account.prepared(input, hash).unwrap();
    let request = pm_venue::RequestBinding::prepared(seq, &receipt);
    engine
        .account
        .execution
        .order_mut(&1)
        .unwrap()
        .prepared_request = Some(request.clone());
    let body = serde_json::to_vec(
        &json!({"success":true,"orderID":format!("0x{}",hex::encode(hash)),"status":"LIVE"}),
    )
    .unwrap();
    let reply = Reply {
        id: 1,
        method: "POST".into(),
        status: 200,
        error: None,
        auth: Some(pm_venue::ExchangeEvidence {
            operation: pm_venue::Operation::Post,
            order_hash: hash,
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            timestamp: 1700000000,
            request,
            response_sha256: pm_codec::sha256(&body),
            response_len: body.len(),
            class: "projected".into(),
        }),
        body,
    };
    (dir, engine, reply)
}
#[test]
fn authenticated_replay_rejects_unbound_responses_and_completes_bound_evidence() {
    for change in 0..8 {
        let (dir, mut engine, mut reply) = private_prepared();
        let auth = reply.auth.as_mut().unwrap();
        match change {
            0 => auth.request.seq = 99,
            1 => auth.request.sha256 = [9; 32],
            2 => auth.request.length = 1,
            3 => auth.order_hash = [8; 32],
            4 => auth.provider = [7; 32],
            5 => auth.owner_sha256 = [6; 32],
            6 => reply.method = "DELETE".into(),
            _ => reply.auth = None,
        }
        append(&mut engine.writer, 4, &reply).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "accepted mismatch {change}");
    }
    let (dir, mut engine, reply) = private_prepared();
    append(&mut engine.writer, 4, &reply).unwrap();
    commit(&mut engine.writer).unwrap();
    drop(engine);
    let replay = Engine::load(&dir.0).unwrap();
    assert_eq!(
        replay.account.execution.orders()[&1].state(),
        pm_oms::OrderState::Ack
    );
    let before = replay.account.summary(false).unwrap();
    drop(replay);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        before
    );
}

#[test]
fn typed_authenticated_edge_rejects_mutated_requests_before_opening_socket() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let identity = crate::identity::Identity::legacy().unwrap();
    let credentials=pm_venue::ApiCredentials::from_json(&serde_json::to_vec(&json!({"api_key":"test-owner","api_secret":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=","passphrase":"public-test-passphrase","address":format!("0x{}",hex::encode(identity.signer))})).unwrap()).unwrap();
    let client = pm_venue::ClobClient::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        credentials,
    )
    .unwrap();
    for role in [
        pm_venue::WalletSigner::Owner,
        pm_venue::WalletSigner::SessionKey,
    ] {
        for mutation in 0u8..17 {
            let option_bits = mutation.saturating_sub(10);
            let (dir, mut engine, _) = private_prepared_with_role(role);
            let stop_root = dir.0.join("stop-root");
            fs::create_dir(&stop_root).unwrap();
            let stop_directory = pm_journal::StopDirectory::new(&stop_root).unwrap();
            let stop = stop_directory.fence().unwrap();
            let identity = engine.account.identity;
            let mut input = engine.account.execution.orders()[&1].input.clone();
            input.id = 2;
            input.salt = 2;
            if mutation >= 11 {
                input.post_only = option_bits & 1 != 0;
            }
            let reservation = engine.account.reserve(&input).unwrap();
            let (body, hash, mut sig) =
                wire::build_for_owner(&input, &identity, &wire::signer().unwrap(), "test-owner")
                    .unwrap();
            let mut value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let mut expected = pm_venue::ExpectedSignedOrder {
                post_only: option_bits & 4 != 0,
                buy_budget: None,
                wallet_signer: role,
                order: wire::order(&input, &identity).unwrap(),
                domain: identity.domain(),
                authorizer: identity.signer,
            };
            match mutation {
                0 => value["owner"] = json!("other-owner"),
                1 => expected.authorizer = [8; 20],
                2 => expected.order.timestamp = [9; 32],
                3 => expected.domain.chain_id = 1,
                8 => {
                    expected.wallet_signer = if role.is_owner() {
                        pm_venue::WalletSigner::SessionKey
                    } else {
                        pm_venue::WalletSigner::Owner
                    }
                }
                7 => value["order"]["salt"] = json!(input.salt.to_string()),
                4 => {
                    let signature = vec![1u8; role.signature_len(identity.signature_type).unwrap()];
                    sig = pm_codec::sha256(&signature);
                    value["order"]["signature"] = json!(format!("0x{}", hex::encode(signature)));
                }
                _ => {}
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            let prepared = pm_journal::PrivatePrepared::from_submission(
                pm_oms::Submission::new(input.intent().unwrap(), option_bits & 2 != 0).unwrap(),
                &reservation,
                bytes,
                hash,
                sig,
            )
            .unwrap();
            let mut receipt = prepared.receipt().clone();
            if mutation == 6 {
                let payload = format!(
                    "private=1\trequest_sha256={}\trequest_len={}\texpiration={}\torder_type=Gtd\tintent_id=2\torder_hash={}\tsig_sha256={}",
                    "01".repeat(32),
                    receipt.request_len(),
                    input.expiration,
                    hex::encode(hash),
                    hex::encode(sig)
                );
                receipt = pm_journal::decode_prepared_receipt(payload.as_bytes()).unwrap();
            }
            let pending = engine
                .writer
                .append_private_prepared(0, 0, prepared, &reservation)
                .unwrap();
            let seq = if mutation == 5 { 99 } else { pending.seq() };
            let mut out = engine.writer.outbox::<PlaceOrder>();
            out.queue(pending).unwrap();
            let proof = commit(&mut engine.writer).unwrap();
            let permit = out.release(&proof).unwrap().pop().unwrap();
            if matches!(mutation, 9 | 10) {
                stop_directory
                    .publish(&pm_journal::StopRecord::new("case", 1, "held permit test").unwrap())
                    .unwrap();
                if mutation == 10 {
                    stop_directory
                        .clear_approved("case", "approval-1", 2)
                        .unwrap();
                }
            }
            assert!(
                client
                    .post(
                        permit,
                        seq,
                        pm_venue::PostAuthorization {
                            receipt: &receipt,
                            expected: &expected,
                            stop: &stop
                        },
                        1700000000
                    )
                    .is_err(),
                "accepted mutation {mutation}"
            );
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }
}
