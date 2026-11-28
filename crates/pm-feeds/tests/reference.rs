//! Independent decimal/ordering expectations for current reference-price envelopes.
#![allow(
    clippy::unwrap_used,
    clippy::unreachable,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use pm_feeds::*;
use serde_json::{json, Value};
fn ack(parser: &mut ReferenceParser, symbol: &str, twap: bool) {
    parser.accept(&json!({"op":"subscribed","rid":format!("pm-{}-{}",symbol,if twap {"twap"} else {"spot"}),
        "channel":if twap {"price.crypto.twap"} else {"price.crypto"},"provider":"chainlink"}).to_string(),1000).unwrap();
}
fn parser() -> ReferenceParser {
    let mut parser = ReferenceParser::new(&[ReferenceSymbol::Btc, ReferenceSymbol::Eth]).unwrap();
    assert!(parser.subscriptions().is_err());
    parser
        .accept(&json!({"op":"authed","rid":AUTH_RID}).to_string(), 1000)
        .unwrap();
    assert_eq!(parser.subscriptions().unwrap().len(), 4);
    for symbol in ["btc", "eth"] {
        for twap in [false, true] {
            ack(&mut parser, symbol, twap);
        }
    }
    parser
}
fn frame(symbol: &str, twap: bool, sequence: u64, snapshot: bool) -> Value {
    let mut p = json!({"symbol":symbol,"source":"chainlink"});
    if twap {
        p["window_seconds"] = 60.into();
    }
    if snapshot {
        p["data"] = json!([{"timestamp":999,"value":60123.5,"full_accuracy_value":"60123.500000500000000000"}]);
    } else {
        p["timestamp"] = 1000.into();
        p["value"] = json!(60123.5);
        p["full_accuracy_value"] = "60123.500001500000000000".into();
    }
    json!({"v":1,"channel":if twap {"price.crypto.twap"} else {"price.crypto"},"seq":sequence,"ts":1000,"snapshot":snapshot,"payload":p})
}
#[test]
fn exact_decimal_prices_round_once_with_ties_even_and_no_float_fallback() {
    for (raw, expected) in [
        ("60123.500000500000000000", 60_123_500_000),
        ("60123.500001500000000000", 60_123_500_002),
        ("1.000000500000000001", 1_000_001),
        ("1.000000499999999999", 1_000_000),
        ("9999999.9999999", 10_000_000_000_000),
        ("0.00000051", 1),
        ("0001.20", 1_200_000),
        ("1", 1_000_000),
    ] {
        assert_eq!(reference_micros(raw).unwrap(), expected, "{raw}");
    }
    for bad in [
        "0",
        "0.0000005",
        "-1",
        "+1",
        "1e2",
        ".1",
        "1.",
        "1..2",
        " 1",
        "NaN",
        "10000001",
        "9999999999999999999999999999999999999999",
    ] {
        assert!(reference_micros(bad).is_err(), "{bad}");
    }
    let mut p = parser();
    let mut f = frame("btcusd", false, 1, true);
    f["payload"]["data"][0]
        .as_object_mut()
        .unwrap()
        .remove("full_accuracy_value");
    assert!(p.accept(&f.to_string(), 1000).is_err());
    assert!(!p.ready());
}
#[test]
fn interleaved_symbols_share_channel_sequence_and_have_separate_snapshot_barriers() {
    let mut p = parser();
    for (symbol, twap, seq) in [
        ("btcusd", false, 1),
        ("ethusd", false, 2),
        ("btcusd", true, 1),
        ("ethusd", true, 2),
    ] {
        let raw = frame(symbol, twap, seq, true).to_string();
        let ReferenceFact::Data { frame } = p.accept(&raw, 1000).unwrap().unwrap() else {
            unreachable!()
        };
        assert_eq!(frame.points[0].price_micros, 60_123_500_000);
        assert_eq!(frame.points[0].exact, "60123.500000500000000000");
        assert_eq!(frame.raw_sha256, pm_codec::sha256(raw.as_bytes()));
    }
    assert!(p.ready());
    let ReferenceFact::Data { frame } = p
        .accept(&frame("btcusd", false, 3, false).to_string(), 1000)
        .unwrap()
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(frame.points[0].price_micros, 60_123_500_002);
    assert_eq!(
        p.accept(&superfluous_snapshot(), 1000).unwrap_err(),
        ReferenceFault::Snapshot
    );
    assert!(!p.ready());
}
fn superfluous_snapshot() -> String {
    frame("btcusd", false, 4, true).to_string()
}
#[test]
fn provider_fallback_ack_binding_data_drops_and_causality_fence_connections() {
    let mut p = ReferenceParser::new(&[ReferenceSymbol::Btc]).unwrap();
    assert!(p.accept(r#"{"op":"authed","rid":"wrong"}"#, 1000).is_err());
    assert!(p
        .accept(&json!({"op":"authed","rid":AUTH_RID}).to_string(), 1000)
        .is_err());
    let mut p = ReferenceParser::new(&[ReferenceSymbol::Btc]).unwrap();
    p.accept(&json!({"op":"authed","rid":AUTH_RID}).to_string(), 1000)
        .unwrap();
    assert_eq!(
        p.accept(
            r#"{"op":"subscribed","channel":"price.crypto","rid":"pm-btc-spot","provider":"pyth"}"#,
            1000
        )
        .unwrap_err(),
        ReferenceFault::Provider
    );
    for f in [
        frame("btcusd", false, 2, true),
        frame("btcusd", false, 1, false),
    ] {
        assert!(parser().accept(&f.to_string(), 1000).is_err());
    }
    for (field, value) in [("dropped", json!(1)), ("ts", json!(1001)), ("v", json!(2))] {
        let mut f = frame("btcusd", false, 1, true);
        f[field] = value;
        assert!(parser().accept(&f.to_string(), 1000).is_err());
    }
    let mut f = frame("btcusd", true, 1, true);
    f["payload"]["window_seconds"] = 30.into();
    assert!(parser().accept(&f.to_string(), 1000).is_err());
    let mut f = frame("btcusd", false, 1, true);
    f["payload"]["data"][0]["timestamp"] = 1001.into();
    assert!(parser().accept(&f.to_string(), 1000).is_err());
}
#[test]
fn empty_snapshots_are_barriers_not_invented_prices_and_control_text_is_not_retained() {
    let mut p = parser();
    for (symbol, twap, seq) in [
        ("btcusd", false, 1),
        ("ethusd", false, 2),
        ("btcusd", true, 1),
        ("ethusd", true, 2),
    ] {
        let mut f = frame(symbol, twap, seq, true);
        f["payload"]["data"] = json!([]);
        let fact = p.accept(&f.to_string(), 1000).unwrap().unwrap();
        let ReferenceFact::Data { frame } = fact else {
            unreachable!()
        };
        assert!(frame.points.is_empty());
    }
    assert!(p.ready());
    assert!(p
        .accept(
            &json!({"op":"pong","rid":PING_RID,"unexpected":"not-recorded-secret"}).to_string(),
            1000
        )
        .unwrap()
        .is_none());
    let error = p
        .accept(
            r#"{"op":"error","code":"not-recorded-secret","message":"also-secret"}"#,
            1000,
        )
        .unwrap_err();
    assert_eq!(format!("{error:?}"), "PeerPolicy");
    assert!(!serde_json::to_string(&error).unwrap().contains("secret"));
}
