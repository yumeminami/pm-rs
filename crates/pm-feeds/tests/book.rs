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
    let invalid = modern.summary().unwrap();
    assert_eq!(invalid.book_sequence, 0);
    assert!(invalid.tick_pips.is_none());
    assert!(invalid.last_trade_pips.is_none());
    assert!(invalid.source_hash.is_none());
    assert!(invalid.best_bid.is_none());
    assert!(invalid.best_ask.is_none());
}
#[test]
fn escaped_event_type_has_the_same_effect_for_single_and_batched_frames() {
    for wrapped in [false, true] {
        let mut normal = state();
        let mut escaped = state();
        let canonical = snapshot().to_string();
        let encoded = canonical.replace(r#""book""#, r#""b\u006fok""#);
        assert_ne!(encoded, canonical);
        let wrap = |text| if wrapped { format!("[{text}]") } else { text };
        raw(&mut normal, wrap(canonical));
        raw(&mut escaped, wrap(encoded));
        assert!(normal.ready() && escaped.ready());
        assert_eq!(
            normal.state_digest().unwrap(),
            escaped.state_digest().unwrap()
        );
    }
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
fn contiguous_same_timestamp_fragments_validate_only_the_complete_book() {
    let mut tracker = state();
    frame(&mut tracker, snapshot());
    let mut first = change("8");
    first["price_changes"][1]["price"] = json!("0.43");
    first["price_changes"][1]["best_bid"] = json!("0.43");
    first["price_changes"][1]["best_ask"] = json!("1");
    let mut second = change("0");
    second["price_changes"][1] = json!({"asset_id":"1234","price":"0.46","size":"0",
        "side":"SELL","best_bid":"0.43","best_ask":"1"});
    let events = [first, second].map(|message| message.to_string());
    let events = [2_u64, 3].map(|sequence| StreamEvent::Frame {
        generation: 1,
        sequence,
        received_ns: 1_001_000_000 + sequence,
        text: events[(sequence - 2) as usize].clone(),
    });
    assert!(events[0].continues_price_change(&events[1]));
    let mut ordinary = tracker.clone();
    assert_eq!(
        ordinary.apply_diagnosed(&events[0]).unwrap().1,
        Some("stream best price mismatch")
    );
    let (facts, fault) = tracker.apply_change_group(&events).unwrap();
    assert!(fault.is_none() && tracker.ready());
    assert_eq!(facts.len(), 1);
    let summary = tracker.summary().unwrap();
    assert_eq!((summary.sequence, summary.book_sequence), (3, 3));
    assert_eq!(summary.best_bid.unwrap().price_pips, 4300);
    assert!(summary.best_ask.is_none());

    let mut gap = state();
    frame(&mut gap, snapshot());
    let mut bad = events.clone();
    if let StreamEvent::Frame { sequence, .. } = &mut bad[1] {
        *sequence = 4;
    }
    assert!(gap.apply_change_group(&bad).is_err());
    assert_eq!(gap.summary().unwrap().sequence, 1);

    let mut wrong_hint = state();
    frame(&mut wrong_hint, snapshot());
    let mut bad = events.clone();
    if let StreamEvent::Frame { text, .. } = &mut bad[1] {
        let mut value: Value = serde_json::from_str(text).unwrap();
        value["price_changes"][1]["best_bid"] = json!("0.40");
        *text = value.to_string();
    }
    assert_eq!(
        wrong_hint.apply_change_group(&bad).unwrap().1,
        Some("stream best price mismatch")
    );
    assert!(!wrong_hint.ready());
}

#[test]
fn a_newer_full_snapshot_supersedes_old_deltas_without_renewing_depth() {
    let mut tracker = state();
    let mut native = snapshot();
    native["timestamp"] = json!("1010");
    frame(&mut tracker, native);
    let delta = |sequence, timestamp| {
        let mut message = change("0");
        message["timestamp"] = json!(timestamp);
        StreamEvent::Frame {
            generation: 1,
            sequence,
            received_ns: 1_015_000_000,
            text: message.to_string(),
        }
    };
    let older = delta(2, "1001");
    let mut legacy = tracker.clone();
    assert_eq!(
        legacy.apply_diagnosed(&older).unwrap().1,
        Some("depth timestamp regression")
    );
    let (facts, fault) = tracker.apply_change_group(&[older]).unwrap();
    assert!(facts.is_empty() && fault.is_none() && tracker.ready());
    let summary = tracker.summary().unwrap();
    assert_eq!(
        (
            summary.sequence,
            summary.book_sequence,
            summary.book_timestamp_ms
        ),
        (2, 1, Some(1010))
    );
    assert!(summary.best_bid.is_some());
    let (facts, fault) = tracker.apply_change_group(&[delta(3, "1010")]).unwrap();
    assert_eq!(facts.len(), 1);
    assert!(fault.is_none() && tracker.summary().unwrap().best_bid.is_none());
}
#[test]
fn delta_preserves_escaped_fields_and_fences_a_mismatched_condition() {
    let mut plain = state();
    let mut escaped = state();
    frame(&mut plain, snapshot());
    frame(&mut escaped, snapshot());
    let delta = change("2").to_string();
    let encoded = delta
        .replace(r#""1234""#, r#""123\u0034""#)
        .replace(r#""BUY""#, r#""B\u0055Y""#);
    assert_ne!(encoded, delta);
    raw(&mut plain, delta);
    raw(&mut escaped, encoded);
    assert!(plain.ready() && escaped.ready());
    assert_eq!(
        plain.state_digest().unwrap(),
        escaped.state_digest().unwrap()
    );

    let mut wrong = change("3");
    wrong["market"] = json!(format!("0x{}", hex::encode([4; 32])));
    let seq = plain.summary().unwrap().sequence + 1;
    let (_, reason) = plain
        .apply_diagnosed(&StreamEvent::Frame {
            generation: 1,
            sequence: seq,
            received_ns: 1_000_000 + seq,
            text: wrong.to_string(),
        })
        .unwrap();
    assert_eq!(reason, Some("stream condition mismatch"));
    assert!(!plain.ready());
}

#[test]
fn ignored_token_still_requires_a_canonical_u256_asset() {
    let mut tracker = state();
    frame(&mut tracker, snapshot());
    let mut delta = change("2");
    delta["price_changes"][0]["asset_id"] =
        json!("115792089237316195423570985008687907853269984665640564039457584007913129639935");
    assert_eq!(facts(&mut tracker, delta.clone()).len(), 1);
    assert!(tracker.ready());
    delta["price_changes"][0]["asset_id"] =
        json!("115792089237316195423570985008687907853269984665640564039457584007913129639936");
    assert!(facts(&mut tracker, delta).is_empty());
    assert!(!tracker.ready());
}

#[test]
fn multiplexed_snapshots_and_deltas_keep_outcome_depth_separate() {
    let mut up = state();
    let mut down_binding = up.binding.clone();
    down_binding.instrument = InstrumentId::from_decimal_str("9999").unwrap().bytes();
    let mut down = BookTracker::new(down_binding).unwrap();
    down.apply(&StreamEvent::Connected { generation: 1 })
        .unwrap();
    let mut down_snapshot = snapshot();
    down_snapshot["asset_id"] = json!("9999");
    let snapshots = json!([snapshot(), down_snapshot]);
    assert_eq!(facts(&mut up, snapshots.clone()).len(), 1);
    assert_eq!(facts(&mut down, snapshots).len(), 1);
    assert_eq!(facts(&mut up, change("2")).len(), 1);
    assert_eq!(facts(&mut down, change("2")).len(), 1);
    assert_eq!(
        up.summary().unwrap().best_bid.unwrap().size_micros,
        2_000_000
    );
    assert_eq!(
        down.summary().unwrap().best_bid.unwrap().size_micros,
        1_234_567
    );
    let mut unrelated = snapshot();
    unrelated["timestamp"] = json!("1002");
    assert_eq!(facts(&mut up, unrelated.clone()).len(), 1);
    assert!(facts(&mut down, unrelated).is_empty());
    assert_eq!(down.summary().unwrap().book_sequence, 2);
    let gap = StreamEvent::Gap {
        generation: 1,
        reason: "stream-backpressure".into(),
    };
    up.apply(&gap).unwrap();
    down.apply(&gap).unwrap();
    assert!(!up.ready());
    assert!(!down.ready());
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
