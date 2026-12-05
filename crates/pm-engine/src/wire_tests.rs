//! Hostile or stale venue observations must not adopt an order or release risk.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::model::{Account, Opening};
use serde_json::{json, Value};

fn fixture(version: u8) -> (Account, Value) {
    fixture_for(version, "GTD", 2_000_000_000)
}

fn fixture_for(version: u8, kind: &str, expiration: u64) -> (Account, Value) {
    let input = Input {
        post_only: false,
        buy_budget: None,
        id: 1,
        token: "1234".into(),
        side: "BUY".into(),
        price: "0.44".into(),
        size: "5".into(),
        order_type: kind.into(),
        expiration,
        salt: 1,
        timestamp_ms: 1700000000000,
        cash_fee_cap: 0,
        share_fee_cap: 0,
    };
    let (_, hash, _) = build(&input).unwrap();
    let mut account = Account::new(Opening {
        portfolio: None,
        clob: None,
        identity: None,
        version,
        cash: 10_000_000,
        token: "1234".into(),
        tick: "0.01".into(),
    })
    .unwrap();
    account.prepared(input, hash).unwrap();
    let base = json!({"id":format!("0x{}",hex::encode(hash)),"status":"LIVE","asset_id":"1234","side":"BUY","price":"0.44","original_size":"5","size_matched":"0","expiration":expiration.to_string(),"owner":OWNER,"maker_address":format!("0x{}",hex::encode(signer().unwrap().address().unwrap())),"order_type":kind});
    (account, base)
}

#[test]
fn share_limit_gtc_snapshot_cannot_increase_the_working_quantity() {
    let (account, mut body) = fixture_for(2, "GTC", 0);
    body["size_matched"] = json!("3.5");
    assert_eq!(classify_body(&account, &body).matched, 3_500_000);
    body["size_matched"] = json!("5.000001");
    assert!(classify_body(&account, &body).alarm);
    assert_eq!(account.available().unwrap(), (7_800_000, 0));
}
#[test]
fn pilot_accepts_reported_partial_gtc_match_without_releasing_reserve() {
    let (mut account, mut body) = fixture_for(2, "GTC", 0);
    body["status"] = json!("MATCHED");
    body["size_matched"] = json!("4.992407");
    assert!(classify_body(&account, &body).alarm);
    let reply = Reply {
        auth: None,
        id: 1,
        method: "GET".into(),
        status: 200,
        body: serde_json::to_vec(&body).unwrap(),
        error: None,
    };
    let order = account.execution.orders().get(&1).unwrap();
    let observed = classify_with_policy(9, &reply, order, true);
    assert_eq!(observed.state, "PartiallyFilled");
    assert_eq!(observed.matched, 4_992_407);
    assert!(!observed.alarm);
    let before = account.available().unwrap();
    account.observe(&observed).unwrap();
    let order = account.execution.orders().get(&1).unwrap();
    assert!(!order.terminal());
    assert_eq!(order.executed().gross, 0);
    assert_eq!(account.available().unwrap(), before);
}
fn classify_body(account: &Account, body: &Value) -> Observation {
    classify(
        9,
        &Reply {
            auth: None,
            id: 1,
            method: "GET".into(),
            status: 200,
            body: serde_json::to_vec(body).unwrap(),
            error: None,
        },
        account.execution.orders().get(&1).unwrap(),
    )
}

#[test]
fn identity_economics_and_status_mismatches_hold_risk() {
    for version in [1, 2] {
        let (account, base) = fixture(version);
        let classify_body = |body: Value| classify_body(&account, &body);
        assert_eq!(classify_body(base.clone()).state, "Live");
        for (key, bad) in [
            ("id", "wrong"),
            ("asset_id", "4321"),
            ("owner", "other"),
            ("maker_address", "0x00"),
            ("price", "0.45"),
            ("side", "SELL"),
            ("original_size", "6"),
            ("expiration", "1999999999"),
            ("order_type", "FOK"),
            ("status", "INVALID"),
            ("size_matched", "6"),
        ] {
            let mut body = base.clone();
            body[key] = json!(bad);
            let observation = classify_body(body);
            assert!(observation.alarm, "{key}");
            assert_eq!(observation.state, "Unknown");
            assert_eq!(observation.matched, 0);
        }
        let absent = classify_body(Value::Null);
        assert!(!absent.alarm);
        assert_eq!(absent.state, "Unknown");
    }
}

#[test]
fn terminal_reversal_cannot_accept_even_an_unchanged_live_matched_quantity() {
    let (mut account, mut body) = fixture(2);
    let intent = {
        let order = account.execution.order_mut(&1).unwrap();
        order
            .observe_state(order.state(), 2_500_000, false)
            .unwrap();
        order.intent
    };
    let key = pm_ledger::ExecutionKey::new(intent.id(), b"reversed-fixture").unwrap();
    let terms = pm_ledger::Execution::new(
        pm_types::Side::Buy,
        pm_types::Micros::new(1_100_000),
        pm_types::Qty::new(2_500_000).unwrap(),
        pm_types::Micros::new(0),
        pm_types::Micros::new(0),
    )
    .unwrap();
    for state in [
        pm_ledger::Settlement::Provisional,
        pm_ledger::Settlement::Reversed,
    ] {
        account
            .execution
            .observe(crate::account::ExecutionFact {
                instrument: intent.instrument(),
                key,
                execution: terms,
                state,
                evidence: pm_ledger::Evidence::Direct,
            })
            .unwrap();
    }
    account
        .execution
        .order_mut(&1)
        .unwrap()
        .transition(pm_oms::OrderEvent::Canceled(
            pm_types::Qty::new(2_500_000).ok(),
        ))
        .unwrap();
    body["size_matched"] = json!("2.5");
    let unsafe_live = classify_body(&account, &body);
    assert!(unsafe_live.alarm);
    assert!(!unsafe_live.definitive);
    assert_eq!(unsafe_live.state, "Canceled");
    assert_eq!(account.available().unwrap(), (7_800_000, 0));
    body["status"] = json!("CANCELED");
    body["size_matched"] = json!("0");
    let canceled = classify_body(&account, &body);
    assert!(!canceled.alarm);
    assert!(canceled.definitive);
    account.observe(&canceled).unwrap();
    assert_eq!(account.available().unwrap(), (10_000_000, 0));
    assert!(!account.financial_pending());
}

#[test]
fn missing_fractional_fill_rounds_risk_up_without_inventing_collateral() {
    let (mut account, mut body) = fixture(2);
    body["status"] = json!("CANCELED");
    body["size_matched"] = json!("0.000001");
    let observation = classify_body(&account, &body);
    assert!(!observation.alarm);
    account.observe(&observation).unwrap();
    assert_eq!(
        account.execution_ledger().unwrap().cash().unwrap().micros(),
        10_000_000
    );
    assert_eq!(account.available().unwrap(), (9_999_999, 0));
    assert!(account.financial_pending());
}

#[test]
fn partial_cancellation_keeps_money_reserved_until_receipt_arrives() {
    let (mut account, mut body) = fixture_for(2, "GTC", 0);
    let order = account.execution.order_mut(&1).unwrap();
    order.transition(OrderEvent::PlaceAccepted).unwrap();
    order.transition(OrderEvent::CancelCommitted).unwrap();
    let intent = order.intent;
    let before = account.available().unwrap();

    let missing = classify_body(&account, &Value::Null);
    account.observe(&missing).unwrap();
    assert_eq!(missing.state, "CancelInFlight");
    assert_eq!(account.available().unwrap(), before);

    body["status"] = json!("CANCELED");
    body["size_matched"] = json!("4.992407");
    let canceled = classify_body(&account, &body);
    assert!(canceled.definitive && !canceled.alarm);
    account.observe(&canceled).unwrap();
    assert_eq!(account.available().unwrap(), (7_803_340, 0));
    assert!(account.financial_pending());

    let fact = crate::account::ExecutionFact {
        instrument: intent.instrument(),
        key: pm_ledger::ExecutionKey::new(intent.id(), b"confirmed-receipt").unwrap(),
        execution: pm_ledger::Execution::new(
            Side::Buy,
            pm_types::Micros::new(2_196_659),
            Qty::new(4_992_407).unwrap(),
            pm_types::Micros::new(0),
            pm_types::Micros::new(0),
        )
        .unwrap(),
        state: pm_ledger::Settlement::Final,
        evidence: pm_ledger::Evidence::Direct,
    };
    account.execution.observe(fact).unwrap();
    assert_eq!(account.available().unwrap(), (7_803_341, 4_992_407));
    assert!(!account.financial_pending());
}

#[test]
fn authenticated_envelope_matches_official_sdk_serialization() {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/identity_vectors.json"
    ))
    .unwrap();
    let sdk: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/sdk_vectors.json"
    ))
    .unwrap();
    let key: [u8; 32] = hex::decode(
        vectors["private_key"]
            .as_str()
            .unwrap()
            .strip_prefix("0x")
            .unwrap(),
    )
    .unwrap()
    .try_into()
    .unwrap();
    let signer = pm_sign::EoaSigner::new(&key).unwrap();
    let mut checked = 0;
    for row in vectors["orders"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["name"].as_str().unwrap().starts_with("ordinary_"))
    {
        let fields = &row["fields"];
        let identity=crate::identity::Identity::from_json(&serde_json::to_vec(&json!({"protocol_version":2,"chain_id":137,"exchange":row["exchange"],"signature_type":3,
            "maker":fields["maker"],"signer":vectors["authorizer"],"metadata":fields["metadata"],"builder":fields["builder"]})).unwrap()).unwrap();
        let input = Input {
            post_only: false,
            buy_budget: None,
            id: 1,
            token: fields["tokenId"].as_str().unwrap().into(),
            side: if fields["side"] == 0 { "BUY" } else { "SELL" }.into(),
            price: "0.44".into(),
            size: "5".into(),
            order_type: "GTD".into(),
            expiration: 2000000000,
            salt: fields["salt"].as_str().unwrap().parse().unwrap(),
            timestamp_ms: fields["timestamp"].as_str().unwrap().parse().unwrap(),
            cash_fee_cap: 0,
            share_fee_cap: 0,
        };
        let (bytes, _, _) = build_for_owner(
            &input,
            &identity,
            &signer,
            "00000000-0000-0000-0000-000000000000",
        )
        .unwrap();
        let actual: Value = serde_json::from_slice(&bytes).unwrap();
        let expected = &sdk["orders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == row["name"])
            .unwrap()["envelope"];
        assert_eq!(&actual, expected, "{}", row["name"]);
        assert!(actual["order"]["salt"].is_u64());
        checked += 1;
    }
    assert_eq!(checked, 4);
}
#[test]
fn v3_wire_matches_sdk_and_rejects_mixed_identity_or_collateral_budget_buys() {
    let all: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/v3_vectors.json"
    ))
    .unwrap();
    for row in all["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "smoke")
    {
        let fields = &row["fields"];
        let identity = crate::identity::Identity::from_json(&serde_json::to_vec(&json!({
            "protocol_version":3,"chain_id":137,"exchange":row["exchange"],
            "signature_type":fields["signatureType"],"maker":fields["maker"],"signer":row["authorizer"],
            "wallet_signer":if row["mode"] == "session" { "session_key" } else { "owner" },
            "metadata":fields["metadata"],"builder":fields["builder"]
        })).unwrap()).unwrap();
        let key: [u8; 32] = hex::decode(
            row["private_key"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
        )
        .unwrap()
        .try_into()
        .unwrap();
        let signer = pm_sign::EoaSigner::new(&key).unwrap();
        let mut input = Input {
            post_only: false,
            buy_budget: None,
            id: 1,
            token: fields["tokenId"].as_str().unwrap().into(),
            side: if fields["side"] == 0 { "BUY" } else { "SELL" }.into(),
            price: "0.44".into(),
            size: "5".into(),
            order_type: "GTD".into(),
            expiration: 2000000000,
            salt: fields["salt"].as_str().unwrap().parse().unwrap(),
            timestamp_ms: 1700000000000,
            cash_fee_cap: 0,
            share_fee_cap: 0,
        };
        let (bytes, hash, _) = build_for_owner(
            &input,
            &identity,
            &signer,
            row["envelope"]["owner"].as_str().unwrap(),
        )
        .unwrap();
        let actual: Value = serde_json::from_slice(&bytes).unwrap();
        let mut expected = row["envelope"].clone();
        expected["postOnly"] = json!(false); // SDK 0.20.1 omits the false default.
        assert_eq!(actual, expected);
        assert_eq!(format!("0x{}", hex::encode(hash)), row["order_digest"]);
        let mut wrong = identity;
        wrong.protocol_version = 2;
        assert!(wrong.validate().is_err());
        wrong = identity;
        wrong.exchange = crate::identity::Identity::legacy().unwrap().exchange;
        assert!(wrong.validate().is_err());
        for kind in ["FAK", "FOK"] {
            input.order_type = kind.into();
            input.expiration = 0;
            assert_eq!(
                build_for_owner(&input, &identity, &signer, "test").is_ok(),
                input.side == "SELL"
            );
        }
    }
}
