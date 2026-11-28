//! Hostile or stale venue observations must not adopt an order or release risk.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::model::{Account, Opening};
use serde_json::{json, Value};

fn fixture(version: u8) -> (Account, Value) {
    let input = Input {
        id: 1,
        token: "1234".into(),
        side: "BUY".into(),
        price: "0.44".into(),
        size: "5".into(),
        order_type: "GTD".into(),
        expiration: 2000000000,
        salt: 1,
        timestamp_ms: 1700000000000,
        cash_fee_cap: 0,
        share_fee_cap: 0,
    };
    let (_, hash, _) = build(&input).unwrap();
    let mut account = Account::new(Opening {
        identity: None,
        version,
        cash: 10_000_000,
        token: "1234".into(),
        tick: "0.01".into(),
    })
    .unwrap();
    account.prepared(input, hash).unwrap();
    let base = json!({"id":format!("0x{}",hex::encode(hash)),"status":"LIVE","asset_id":"1234","side":"BUY","price":"0.44","original_size":"5","size_matched":"0","expiration":"2000000000","owner":OWNER,"maker_address":format!("0x{}",hex::encode(signer().unwrap().address().unwrap())),"order_type":"GTD"});
    (account, base)
}
fn classify_body(account: &Account, body: &Value) -> Observation {
    classify(
        9,
        &Reply {
            id: 1,
            method: "GET".into(),
            status: 200,
            body: serde_json::to_vec(body).unwrap(),
            error: None,
        },
        account.orders.get(&1).unwrap(),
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
    let order = account.orders.get_mut(&1).unwrap();
    order.state = pm_oms::OrderState::Canceled;
    order.matched = 2_500_000;
    order.executed.gross = 2_500_000;
    order.executed.reversed = 1;
    order.reconcile_needed = true;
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
        account.executions.ledger().cash().unwrap().micros(),
        10_000_000
    );
    assert_eq!(account.available().unwrap(), (9_999_999, 0));
    assert!(account.financial_pending());
}
