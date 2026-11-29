//! Raw venue messages are independent of the pure book's update representation.
#![cfg(feature = "market-stream")]
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
use pm_feeds::{BookBinding, BookTracker, StreamEvent};
use pm_types::InstrumentId;
use serde_json::{json, Value};
fn facts(s: &mut BookTracker, v: Value) -> Vec<pm_feeds::MarketFact> {
    let sequence = s.summary().unwrap().sequence + 1;
    s.apply_with_facts(&StreamEvent::Frame {
        generation: s.generation(),
        sequence,
        received_ns: sequence,
        text: v.to_string(),
    })
    .unwrap()
}
#[test]
fn diagnosed_fold_preserves_facts_readiness_and_existing_state_digest() {
    let mut ordinary = state();
    let mut diagnosed = ordinary.clone();
    let mut stale = snapshot();
    stale["timestamp"] = json!("999");
    let mut crossed = snapshot();
    crossed["bids"][0]["price"] = json!("0.5");
    let mut faults = Vec::new();
    for (index, message) in [
        snapshot(),
        change("2"),
        stale,
        change("3"),
        crossed,
        snapshot(),
    ]
    .into_iter()
    .enumerate()
    {
        let event = StreamEvent::Frame {
            generation: 1,
            sequence: u64::try_from(index).unwrap() + 1,
            received_ns: 1_000_000,
            text: message.to_string(),
        };
        let original = ordinary.apply_with_facts(&event).unwrap();
        let (observed, fault) = diagnosed.apply_diagnosed(&event).unwrap();
        assert_eq!(original, observed);
        assert_eq!(
            ordinary.state_digest().unwrap(),
            diagnosed.state_digest().unwrap()
        );
        assert_eq!(ordinary.ready(), diagnosed.ready());
        faults.extend(fault);
    }
    assert_eq!(
        faults,
        [
            "depth timestamp regression",
            "depth snapshot required",
            "depth crossed"
        ]
    );
}
#[test]
fn parser_versions_preserve_legacy_replay_and_new_frames_are_atomic() {
    let trade = json!({"event_type":"last_trade_price","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1234","timestamp":"1002","price":"0.43","side":"buy","size":""});
    let mut legacy = state();
    let mut snap = snapshot();
    snap["tick_size"] = json!(42);
    frame(&mut legacy, snap);
    assert!(legacy.ready());
    assert!(facts(&mut legacy, trade.clone()).is_empty());
    assert!(!legacy.ready());
    let mut binding = state().binding;
    binding.version = 2;
    let mut modern = BookTracker::new(binding).unwrap();
    modern
        .apply(&StreamEvent::Connected { generation: 1 })
        .unwrap();
    let mut snap = snapshot();
    snap["tick_size"] = json!("0.01");
    assert_eq!(facts(&mut modern, snap).len(), 2);
    assert!(matches!(
        facts(&mut modern, trade.clone()).first(),
        Some(pm_feeds::MarketFact::Trade {
            size: None,
            side: pm_types::Side::Buy,
            ..
        })
    ));
    let mut change = change("2");
    change["price_changes"][1]["side"] = json!("buy");
    change["price_changes"][1]["best_bid"] = json!("");
    assert_eq!(facts(&mut modern, change).len(), 1);
    assert!(modern.ready());
    let mut sized = trade;
    sized["size"] = json!("1.234567");
    assert!(facts(&mut modern, json!([sized,{"event_type":"unknown"}])).is_empty());
    assert!(!modern.ready());
}
fn state() -> BookTracker {
    let mut s = BookTracker::new(BookBinding {
        version: 1,
        provider: [1; 32],
        condition: [3; 32],
        instrument: InstrumentId::from_decimal_str("1234").unwrap().bytes(),
    })
    .unwrap();
    s.apply(&StreamEvent::Connected { generation: 1 }).unwrap();
    s
}
fn snapshot() -> Value {
    json!({"event_type":"book","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1234","timestamp":"1000","hash":"opaque-value","bids":[{"price":"0.42","size":"1.234567"}],"asks":[{"price":"0.46","size":"7.5"}],"unknown":{"ignored":true}})
}
fn frame(s: &mut BookTracker, v: Value) {
    raw(s, v.to_string());
}
fn raw(s: &mut BookTracker, text: String) {
    let v = s.summary().unwrap();
    s.apply(&StreamEvent::Frame {
        generation: v.generation,
        sequence: v.sequence + 1,
        received_ns: 1000001 + v.sequence,
        text,
    })
    .unwrap();
}
fn change(size: &str) -> Value {
    json!({"event_type":"price_change","market":format!("0x{}",hex::encode([3;32])),"timestamp":"1001","price_changes":[{"asset_id":"9999","price":"0.1","size":"5","side":"BUY"},{"asset_id":"1234","price":"0.42","size":size,"side":"BUY","best_bid":if size=="0" {"0"}else{"0.42"},"best_ask":"0.46"}]})
}
#[test]
fn raw_snapshot_batch_delta_and_prints_keep_exact_units() {
    let mut s = state();
    frame(&mut s, json!([snapshot()]));
    let initial = s.summary().unwrap();
    assert_eq!(initial.best_bid.unwrap().size_micros, 1_234_567);
    frame(&mut s, change("2.000001"));
    assert_eq!(
        s.summary().unwrap().best_bid.unwrap().size_micros,
        2_000_001
    );
    let sequence = s.summary().unwrap().book_sequence;
    frame(
        &mut s,
        json!({"event_type":"last_trade_price","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1234","timestamp":"1002","price":"0.43","side":"BUY","size":"4.000001"}),
    );
    assert_eq!(s.summary().unwrap().last_trade_pips, Some(4300));
    assert_eq!(s.summary().unwrap().book_sequence, sequence);
    frame(&mut s, change("0"));
    assert!(s.ready());
    assert!(s.summary().unwrap().best_bid.is_none());
}
#[test]
fn malformed_relevant_inputs_remove_readiness_and_cannot_partly_apply() {
    let mut cases = Vec::new();
    let mut v = snapshot();
    v["bids"][0]["price"] = json!(0.42);
    cases.push(v);
    let mut v = snapshot();
    v["asks"][0]["price"] = json!("0.41");
    cases.push(v);
    let mut v = snapshot();
    v["timestamp"] = json!("999");
    cases.push(v);
    let mut v = snapshot();
    v["market"] = json!(format!("0x{}", hex::encode([4; 32])));
    cases.push(v);
    let mut v = snapshot();
    v["asset_id"] = json!("01234");
    cases.push(v);
    let mut v = change("2");
    v["price_changes"][1]["best_bid"] = json!("0.44");
    cases.push(v);
    let mut v = snapshot();
    v["bids"] = json!([{"price":"0.42","size":"1"},{"price":"0.42","size":"2"}]);
    cases.push(v);
    cases.push(json!({"event_type":"not-a-supported-update"}));
    for mut v in cases {
        if v["event_type"] == "book" && v["timestamp"] == "1000" {
            v["timestamp"] = json!("1002");
        }
        let mut s = state();
        frame(&mut s, snapshot());
        frame(&mut s, json!([change("2"), v]));
        assert!(!s.ready());
        assert!(s.summary().unwrap().best_bid.is_none());
    }
    let mut valid = snapshot();
    valid["timestamp"] = json!("1002");
    let mut s = state();
    frame(&mut s, snapshot());
    frame(&mut s, json!([change("2"), valid]));
    assert!(s.ready());
    let mut s = state();
    frame(&mut s, snapshot());
    raw(
        &mut s,
        "{\"event_type\":\"book\",\"event_type\":\"price_change\"}".into(),
    );
    assert!(!s.ready());
}
#[test]
fn generations_and_gaps_require_a_new_snapshot_and_exact_local_sequence() {
    let mut s = state();
    frame(&mut s, change("2"));
    assert!(!s.ready());
    s.apply(&StreamEvent::Gap {
        generation: 1,
        reason: "stream-closed".into(),
    })
    .unwrap();
    assert!(s
        .apply(&StreamEvent::Frame {
            generation: 1,
            sequence: 2,
            received_ns: 1,
            text: snapshot().to_string()
        })
        .is_err());
    s.apply(&StreamEvent::Connected { generation: 2 }).unwrap();
    frame(&mut s, snapshot());
    assert!(s.ready());
    let before = s.summary().unwrap();
    assert!(s
        .apply(&StreamEvent::Frame {
            generation: 2,
            sequence: 3,
            received_ns: 2,
            text: change("2").to_string()
        })
        .is_err());
    assert_eq!(s.summary().unwrap(), before);
}

#[test]
fn public_stream_binding_rejects_credentials_redirect_targets_and_wrong_origins() {
    let instrument = InstrumentId::from_decimal_str("1234").unwrap();
    let config = |endpoint: &str| pm_feeds::StreamConfig {
        version: 1,
        endpoint: endpoint.into(),
        condition_id: format!("0x{}", hex::encode([3; 32])),
        proxy: None,
    };
    for endpoint in [
        "wss://ws-subscriptions-clob.polymarket.com/ws/market",
        "ws://127.0.0.1:1234/ws/market",
        "ws://[::1]:1234/ws/market",
    ] {
        assert!(config(endpoint).binding(instrument).is_ok());
    }
    for endpoint in [
        "ws://ws-subscriptions-clob.polymarket.com/ws/market",
        "wss://other.example/ws/market",
        "ws://localhost:1234/ws/market",
        "ws://user:secret@127.0.0.1:1234/ws/market",
        "ws://127.0.0.1:1234/ws/user",
        "ws://127.0.0.1:1234/ws/market?auth=secret",
        "ws://127.0.0.1:1234/ws/market#fragment",
        "ws://127.0.0.1:0/ws/market",
        "wss://ws-subscriptions-clob.polymarket.com:8443/ws/market",
    ] {
        assert!(config(endpoint).binding(instrument).is_err(), "{endpoint}");
    }
    let mut source = config("wss://ws-subscriptions-clob.polymarket.com/ws/market");
    let binding = source.binding(instrument).unwrap();
    for proxy in ["http://127.0.0.1:7890", "http://[::1]:7890/"] {
        source.proxy = Some(proxy.into());
        assert_eq!(source.binding(instrument).unwrap(), binding);
    }
    for proxy in [
        "http://example.com:7890",
        "http://192.0.2.1:7890",
        "https://127.0.0.1:7890",
        "http://localhost:7890",
        "http://user:secret@127.0.0.1:7890",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:7890/path",
        "http://127.0.0.1:7890/?key=secret",
        "http://127.0.0.1:7890/#x",
    ] {
        source.proxy = Some(proxy.into());
        assert!(source.binding(instrument).is_err(), "{proxy}");
    }
}
#[test]
fn captured_public_frames_match_every_durable_book_decision() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/market-stream/public_frames.json"
    ))
    .unwrap();
    let mut state =
        BookTracker::new(serde_json::from_value(fixture["binding"].clone()).unwrap()).unwrap();
    for row in fixture["events"].as_array().unwrap() {
        state
            .apply(&serde_json::from_value(row["input"].clone()).unwrap())
            .unwrap();
        assert_eq!(
            serde_json::to_value(state.summary().unwrap()).unwrap(),
            row["decision"]
        );
    }
}
