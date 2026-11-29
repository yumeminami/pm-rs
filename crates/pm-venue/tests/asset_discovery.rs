//! Asset scans retain every allocation's identity; only the engine adopts it.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "../../pm-engine/tests/common/clob.rs"]
mod clob;
use pm_types::InstrumentId;
use pm_venue::{fetch_asset_trades, ApiCredentials};
use serde_json::json;
fn fetch(rows: Vec<serde_json::Value>) -> (pm_venue::Result<pm_venue::AssetPage>, clob::Clob) {
    let server = clob::Clob::new(vec![clob::page(rows, "LTE=")]);
    let credentials =
        ApiCredentials::from_json(&serde_json::to_vec(&clob::fixture()["credentials"]).unwrap())
            .unwrap();
    let result = fetch_asset_trades(
        &server.endpoint,
        &credentials,
        [2; 20],
        InstrumentId::from_decimal_str("1234").unwrap(),
        "MA==",
        1700000000,
    );
    (result, server)
}
#[test]
fn asset_read_preserves_wrong_identity_for_owner_rejection_and_redacts_credentials() {
    let hash = format!("0x{}", "03".repeat(32));
    let wallet = format!("0x{}", "02".repeat(20));
    let taker = clob::row(&hash, &wallet, "taker", "2");
    let mut maker = clob::row(&hash, &wallet, "makers", "5");
    maker["trader_side"] = json!("MAKER");
    maker["maker_orders"] = json!([
        {"order_id":hash,"owner":"wrong-owner","maker_address":wallet,"asset_id":"5678","side":"SELL","matched_amount":"3","price":"0.4"},
        {"order_id":format!("0x{}", "04".repeat(32)),"owner":"other-owner","maker_address":format!("0x{}", "05".repeat(20)),"asset_id":"1234","side":"BUY","matched_amount":"2","price":"0.4"}
    ]);
    let (result, server) = fetch(vec![taker, maker]);
    let page = result.unwrap();
    assert_eq!(page.allocations.len(), 3);
    let wrong = &page.allocations[1];
    assert_eq!(wrong.order_hash, [3; 32]);
    assert_eq!(wrong.owner_sha256, pm_codec::sha256(b"wrong-owner"));
    assert_eq!(
        wrong.instrument,
        InstrumentId::from_decimal_str("5678").unwrap().bytes()
    );
    assert!(!wrong.buy);
    assert_eq!(wrong.trade.quantity_micros, 3_000_000);
    assert_eq!(page.allocations[2].wallet, [5; 20]);
    assert_eq!(page.allocations[0].trade.quantity_micros, 2_000_000);
    let calls = server.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains(&format!(
        "poly_signature: {}\r\n",
        clob::fixture()["signature"].as_str().unwrap()
    )));
    let persisted = serde_json::to_string(&page).unwrap();
    for field in ["api_key", "api_secret", "passphrase"] {
        assert!(!persisted.contains(clob::fixture()["credentials"][field].as_str().unwrap()));
    }
    assert!(!persisted.contains("wrong-owner"));
}
#[test]
fn repeated_allocation_and_overlarge_or_malformed_pages_are_rejected() {
    let row = clob::row(
        &format!("0x{}", "03".repeat(32)),
        &format!("0x{}", "02".repeat(20)),
        "duplicate",
        "1",
    );
    assert!(fetch(vec![row.clone(), row.clone()]).0.is_err());
    assert!(fetch(vec![row.clone(); 1001]).0.is_err());
    for field in [
        "side",
        "maker_address",
        "taker_order_id",
        "transaction_hash",
        "trader_side",
    ] {
        let mut bad = row.clone();
        bad[field] = json!("invalid-canary-value");
        let error = fetch(vec![bad]).0.unwrap_err().to_string();
        assert!(!error.contains("invalid-canary-value"));
    }
}
