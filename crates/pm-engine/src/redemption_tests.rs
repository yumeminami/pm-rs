//! Signed holdings, exact conversion, balance cuts and offline replay in one owner.
use super::*;
use crate::{authorizations::Event as Auth, instruments::Config};
use pm_types::{InstrumentId, Micros};
use pm_venue::{PositionLedger, ReceiptEvidence};

pub(in crate::engine) fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../fixtures/router_redemption.json")).unwrap()
}
fn instrument(s: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(s).unwrap()
}
pub(in crate::engine) fn balance(e: &mut Engine, at: u64, height: u64, cash: i64, shares: &[i64]) {
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for (index, id) in ids.into_iter().enumerate() {
        let mut event =
            serde_json::to_value(portfolio::balance(e, id, at, height, cash, shares[index]))
                .unwrap();
        event["evidence"]["positions"] = json!("position_manager");
        e.record_balances_for(id, serde_json::from_value(event).unwrap())
            .unwrap();
    }
}
pub(in crate::engine) fn authorize(e: &mut Engine, at: u64) {
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in ids {
        let context = e.account.authorization_context_for(id).unwrap();
        e.record_authorizations_for(id, Auth::Begin { at, context })
            .unwrap();
        e.record_authorizations_for(id, authorization_replay::round(e, context, at, 20_000_000))
            .unwrap();
    }
}
pub(in crate::engine) fn signed(e: &mut Engine, id: u64, token: &str, size: &str) -> [u8; 32] {
    let input: Input = serde_json::from_value(json!({"id":id,"token":token,"side":"BUY","price":"0.44","size":size,"order_type":"GTD","expiration":2000000000,"salt":id,"timestamp_ms":1700000000000u64,"cash_fee_cap":30_000})).unwrap();
    let hold = e.account.reserve(&input).unwrap();
    let (body, hash, sig) = wire::build_for_owner(
        &input,
        &e.account.identity,
        &wire::signer().unwrap(),
        "test-owner",
    )
    .unwrap();
    let prepared =
        pm_journal::PrivatePrepared::from_intent(input.intent().unwrap(), &hold, body, hash, sig)
            .unwrap();
    let receipt = prepared.receipt().clone();
    append(&mut e.writer, 1, &input).unwrap();
    append(&mut e.writer, 2, &id).unwrap();
    let seq = e
        .writer
        .append_private_prepared(0, 0, prepared, &hold)
        .unwrap()
        .seq();
    commit(&mut e.writer).unwrap();
    e.account.prepared(input, hash).unwrap();
    e.account.execution.order_mut(&id).unwrap().prepared_request =
        Some(pm_venue::RequestBinding::prepared(seq, &receipt));
    hash
}
pub(in crate::engine) fn fill_receipt(
    e: &Engine,
    id: u64,
    hash: [u8; 32],
    token: &str,
    size: u64,
    cash: u64,
    fee: u64,
) -> ReceiptEvidence {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/ctf_v2_receipts.json")).unwrap();
    let mut proof: ReceiptEvidence = serde_json::from_value(value["buy"].clone()).unwrap();
    proof.transaction[0] = u8::try_from(id).unwrap();
    for reading in &mut proof.readings {
        let mut reply: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        let receipt = &mut reply["result"];
        receipt["transactionHash"] = json!(format!("0x{}", hex::encode(proof.transaction)));
        receipt["logs"].as_array_mut().unwrap().truncate(1);
        let log = &mut receipt["logs"][0];
        log["transactionHash"] = json!(format!("0x{}", hex::encode(proof.transaction)));
        log["address"] = json!(pm_venue::EXCHANGE_V3);
        log["topics"][1] = json!(format!("0x{}", hex::encode(hash)));
        log["topics"][2] = json!(format!(
            "0x{}{}",
            "00".repeat(12),
            hex::encode(e.account.identity.maker)
        ));
        let words = [
            [0; 32],
            instrument(token).bytes(),
            pm_sign::word(&cash.to_be_bytes()).unwrap(),
            pm_sign::word(&size.to_be_bytes()).unwrap(),
            pm_sign::word(&fee.to_be_bytes()).unwrap(),
            [0; 32],
            [0; 32],
        ];
        log["data"] = json!(format!("0x{}", hex::encode(words.concat())));
        reading.receipt = reply.to_string();
    }
    proof
}
pub(in crate::engine) fn fill(
    e: &mut Engine,
    id: u64,
    hash: [u8; 32],
    token: &str,
    size: u64,
    cash: u64,
    fee: u64,
) {
    let proof = fill_receipt(e, id, hash, token, size, cash, fee);
    e.apply_receipt(id, proof).unwrap();
    let o = &e.account.execution.orders()[&id];
    let original = if o.input.buy_budget.is_some() {
        let n = o.intent.signed_shares().micros();
        format!("{}.{:06}", n / 1_000_000, n % 1_000_000)
    } else {
        o.input.size.clone()
    };
    let matched = if size.is_multiple_of(1_000_000) {
        (size / 1_000_000).to_string()
    } else {
        format!("{}.{:06}", size / 1_000_000, size % 1_000_000)
    };
    let body = serde_json::to_vec(&json!({"id":format!("0x{}",hex::encode(hash)),"status":"CANCELED",
        "asset_id":o.input.token,"side":o.input.side,"price":o.input.price,"original_size":original,
        "size_matched":matched,"expiration":o.input.expiration.to_string(),"owner":o.owner_ref,
        "maker_address":format!("0x{}",hex::encode(o.identity.maker)),"order_type":o.input.order_type})).unwrap();
    let binding = e.account.opening.clob.as_ref().unwrap();
    e.record_reply(Reply {
        id,
        method: "GET".into(),
        status: 200,
        error: None,
        auth: Some(pm_venue::ExchangeEvidence {
            operation: pm_venue::Operation::Get,
            order_hash: hash,
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            timestamp: 1001,
            request: pm_venue::RequestBinding::new(0, &[]),
            response_sha256: pm_codec::sha256(&body),
            response_len: body.len(),
            class: "projected".into(),
        }),
        body,
    })
    .unwrap();
}
pub(in crate::engine) fn initial(
    path: &Path,
    providers: &[String; 2],
    tokens: &[String],
    origin: &str,
) -> Engine {
    let mut identity = crate::identity::Identity::legacy().unwrap();
    identity.protocol_version = 3;
    identity.exchange = hex::decode(pm_venue::EXCHANGE_V3.trim_start_matches("0x"))
        .unwrap()
        .try_into()
        .unwrap();
    let mut e = Engine::initialize(
        path,
        Opening {
            version: 6,
            cash: 10_000_000,
            token: tokens[0].clone(),
            tick: "0.01".into(),
            identity: Some(identity),
            clob: Some(pm_venue::ClobBinding {
                origin: origin.into(),
                owner_sha256: pm_codec::sha256(b"test-owner"),
            }),
            portfolio: Some(
                tokens
                    .iter()
                    .map(|t| Config {
                        token: t.clone(),
                        tick: "0.01".into(),
                    })
                    .collect(),
            ),
        },
    )
    .unwrap();
    let rpc =
        pm_venue::BalanceRpc::for_positions(providers, PositionLedger::PositionManager).unwrap();
    let auth = pm_venue::AuthorizationRpc::for_positions(
        providers,
        pm_venue::WalletSigner::Owner,
        PositionLedger::PositionManager,
    )
    .unwrap();
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in &ids {
        e.record_balances_for(
            *id,
            BalanceEvent::Bind {
                at: 1000,
                binding: rpc.binding().clone(),
            },
        )
        .unwrap();
        e.record_authorizations_for(
            *id,
            Auth::Bind {
                at: 1001,
                binding: auth.binding().clone(),
            },
        )
        .unwrap();
    }
    for at in [1000, 1001] {
        balance(
            &mut e,
            at,
            at.checked_sub(902).unwrap(),
            10_000_000,
            &vec![0; tokens.len()],
        );
    }
    authorize(&mut e, 1001);
    e
}
fn seed(path: &Path, providers: &[String; 2]) -> Engine {
    let f = fixture();
    let mut tokens: Vec<String> = f["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect();
    tokens.push(f["next_token"].as_str().unwrap().into());
    let mut e = initial(path, providers, &tokens, "http://127.0.0.1:9");
    let a = signed(&mut e, 1, &tokens[0], "5");
    let b = signed(&mut e, 2, &tokens[1], "3");
    fill(&mut e, 1, a, &tokens[0], 5_000_000, 2_000_000, 30_000);
    fill(&mut e, 2, b, &tokens[1], 3_000_000, 1_200_000, 18_000);
    // The second leg sorts before the spare next-market position.
    for at in [1002, 1003] {
        balance(
            &mut e,
            at,
            at.checked_sub(804).unwrap(),
            6_752_000,
            &[5_000_000, 3_000_000, 0],
        );
    }
    authorize(&mut e, 1003);
    e
}
fn opened() -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-redemption-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let e = seed(
        &dir.0,
        &["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()],
    );
    (dir, e)
}
pub(in crate::engine) fn proof(e: &Engine) -> ReceiptEvidence {
    let mut proof: ReceiptEvidence = serde_json::from_value(fixture()["evidence"].clone()).unwrap();
    for (index, reading) in proof.readings.iter_mut().enumerate() {
        reading.provider = e
            .account
            .primary
            .balances
            .as_ref()
            .unwrap()
            .binding
            .providers[index];
        reading.receipt = reading
            .receipt
            .replace(&"22".repeat(20), &hex::encode(e.account.identity.maker));
    }
    proof
}
#[test]
fn redemption_reuses_cash_after_fresh_balances_and_replays_exactly() {
    let (dir, mut e) = opened();
    let proof = proof(&e);
    e.record_redemption(proof.clone()).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_418_666
    );
    assert_eq!(e.account.execution.book().cash_fees().micros(), 48_000);
    assert_eq!(
        e.account
            .execution
            .book()
            .ledger(e.account.primary.id)
            .unwrap()
            .settled_shares()
            .micros(),
        0
    );
    assert!(
        e.account
            .spendable_for(instrument(fixture()["next_token"].as_str().unwrap()))
            .unwrap()
            .0
            <= 6_752_000
    );
    let current = fs::read(dir.0.join(SEGMENT)).unwrap();
    e.record_redemption(proof).unwrap();
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), current);
    let before = pm_venue::BalanceBlock {
        height: 199,
        hash: [3; 32],
        timestamp: 1003,
    };
    assert_eq!(
        e.account
            .balance_at_for(e.account.primary.id, before)
            .unwrap()
            .unwrap()
            .shares,
        5_000_000
    );
    let at = pm_venue::BalanceBlock {
        height: 200,
        hash: [0x88; 32],
        timestamp: 1004,
    };
    assert_eq!(
        e.account
            .balance_at_for(e.account.primary.id, at)
            .unwrap()
            .unwrap()
            .cash,
        10_418_666
    );
    assert!(e
        .account
        .balance_at_for(
            e.account.primary.id,
            pm_venue::BalanceBlock {
                hash: [3; 32],
                ..at
            }
        )
        .unwrap()
        .is_none());
    assert_eq!(
        e.account
            .balance_debts_for(e.account.primary.id, 199)
            .unwrap()
            .shares,
        5_000_000
    );
    for at in [1004, 1005] {
        balance(
            &mut e,
            at,
            at.checked_sub(803).unwrap(),
            10_418_666,
            &[0, 0, 0],
        );
    }
    authorize(&mut e, 1005);
    assert_eq!(
        e.account
            .spendable_for(instrument(fixture()["next_token"].as_str().unwrap()))
            .unwrap()
            .0,
        10_418_666
    );
    signed(&mut e, 3, fixture()["next_token"].as_str().unwrap(), "20");
    let old = e.account.execution.orders()[&1].input.clone();
    let mut blocked = old.clone();
    blocked.id = 4;
    assert!(e.account.reserve(&blocked).is_err());
    let expected = e.account.summary(false).unwrap();
    assert_eq!(expected, e.account.reference_summary(false).unwrap());
    drop(e);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        expected
    );
}
#[test]
fn changed_proof_and_forged_decision_cannot_publish() {
    let (dir, mut e) = opened();
    let proof = proof(&e);
    let mut record = e.account.redemption_record(proof.clone()).unwrap();
    record.decision.cash_micros += 1;
    let before = e.account.summary(false).unwrap();
    assert!(e.account.apply_redemption(&record).is_err());
    assert_eq!(e.account.summary(false).unwrap(), before);
    e.record_redemption(proof.clone()).unwrap();
    let current = fs::read(dir.0.join(SEGMENT)).unwrap();
    let mut changed = proof;
    for r in &mut changed.readings {
        r.receipt = r.receipt.replace(&"88".repeat(32), &"aa".repeat(32));
        r.canonical = r.canonical.replace(&"88".repeat(32), &"aa".repeat(32));
    }
    assert!(e.record_redemption(changed).is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), current);
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    append(&mut e.writer, 13, &record).unwrap();
    commit(&mut e.writer).unwrap();
    drop(e);
    assert!(Engine::load(&dir.0).is_err());
}
#[test]
fn unsettled_orders_wrong_providers_and_partial_conversion_are_held() {
    let (_dir, mut e) = opened();
    let mut p = proof(&e);
    p.readings[0].provider = [91; 32];
    assert!(e.record_redemption(p).is_err());
    let p = proof(&e);
    let id = e.account.primary.id;
    let before = e.account.execution.book().cash().unwrap();
    assert!(e
        .account
        .execution
        .convert_inventory(&[(id, Micros::new(1))], Micros::new(0))
        .is_err());
    assert_eq!(e.account.execution.book().cash().unwrap(), before);
    let token = e.account.execution.orders()[&1].input.token.clone();
    signed(&mut e, 3, &token, "1");
    assert!(e.record_redemption(p).is_err());
}
#[test]
#[ignore = "independent process fixture supplies directory and loopback providers"]
fn generate_redemption_seed() {
    let path = PathBuf::from(std::env::var("PM_REDEMPTION_SEED_DIR").unwrap());
    let providers: [String; 2] =
        serde_json::from_str(&std::env::var("PM_REDEMPTION_PROVIDERS").unwrap()).unwrap();
    let e = seed(&path, &providers);
    let p = proof(&e);
    fs::write(
        path.with_extension("redemption.json"),
        serde_json::to_vec(&p).unwrap(),
    )
    .unwrap();
    println!("{}", e.account.summary(false).unwrap());
}
