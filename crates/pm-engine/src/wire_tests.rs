//! Hostile or stale venue observations must not adopt an order or release risk.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::model::{Account, Opening};
use serde_json::{json, Value};

#[test]
fn identity_economics_and_status_mismatches_hold_risk() {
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
    };
    let (_, hash, _) = build(&input).unwrap();
    let mut account = Account::new(Opening {
        version: 1,
        cash: 10_000_000,
        token: "1234".into(),
        tick: "0.01".into(),
    })
    .unwrap();
    account.prepared(input, hash).unwrap();
    let order = account.orders.get(&1).unwrap();
    let base = json!({"id":format!("0x{}",hex::encode(hash)),"status":"LIVE","asset_id":"1234","side":"BUY","price":"0.44","original_size":"5","size_matched":"0","expiration":"2000000000","owner":OWNER,"maker_address":format!("0x{}",hex::encode(signer().unwrap().address().unwrap())),"order_type":"GTD"});
    let classify_body = |body: Value| {
        classify(
            9,
            &Reply {
                id: 1,
                method: "GET".into(),
                status: 200,
                body: serde_json::to_vec(&body).unwrap(),
                error: None,
            },
            order,
        )
    };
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
