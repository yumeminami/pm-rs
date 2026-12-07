//! Public discovery fixtures and strict condition-result evidence boundaries.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use pm_feeds::*;
use serde_json::{json, Value};
fn row() -> Value {
    json!({"data":[{"condition_id":format!("0x{}", "03".repeat(32)),"status":"resolved","payouts":[1000000,0],"resolved_at":"2026-11-28T07:25:17Z","resolved_block":80000000,"transaction_hash":format!("0x{}", "07".repeat(32)),"log_index":"3","market_type":"BINARY","resolution_source":"reported"}]})
}
fn parse(v: &Value) -> Result<Option<Resolution>> {
    parse_resolution(&serde_json::to_vec(v).unwrap(), [3; 32])
}
#[test]
fn missing_event_identity_needs_a_binary_position_manager_locator() {
    let mut reply = row();
    reply["data"][0]["transaction_hash"] = json!("");
    reply["data"][0]["log_index"] = json!("");
    let body = reply.to_string();
    assert!(parse(&reply).is_err());
    assert_eq!(
        missing_binary_resolution_log(body.as_bytes(), [3; 32]),
        Some(80_000_000)
    );
    assert_eq!(
        missing_binary_resolution_log(body.as_bytes(), [4; 32]),
        None
    );
    let mut metadata = market();
    assert!(parse_binary_resolution_with_log(body.as_bytes(), &metadata, [7; 32], 3).is_err());
    metadata.route = Route::PositionManager;
    let verified =
        parse_binary_resolution_with_log(body.as_bytes(), &metadata, [7; 32], 3).unwrap();
    assert_eq!(verified.payouts_micros, [1_000_000, 0]);
    assert_eq!(verified.log_index, 3);
}
fn market() -> MarketData {
    let mut m = discover_market(
        include_bytes!("../../../fixtures/paired/public-discovery.json"),
        "https://gamma-api.polymarket.com",
        "btc-updown-5m-1795879800",
    )
    .unwrap();
    m.condition = [3; 32];
    m
}
#[test]
fn condition_result_has_explicit_units_and_preserves_outcome_order() {
    let mut v = row();
    assert_eq!(parse(&v).unwrap().unwrap().payouts_micros, [1_000_000, 0]);
    v["data"][0]["payouts"] = json!([500000, 500000]);
    let r = parse(&v).unwrap().unwrap();
    assert_eq!(r.payouts_micros, [500_000, 500_000]);
    assert_eq!(r.at_ns, 1_795_850_717_000_000_000);
    assert_eq!(r.log_index, 3);
    v["data"][0]["status"] = json!("disputed");
    assert!(parse(&v).unwrap().is_none()); // Values in a nonterminal row confer no authority.
    assert!(parse(&json!({"data":[]})).unwrap().is_none());
}
#[test]
fn malformed_or_ambiguous_terminal_results_never_produce_payouts() {
    for (key, bad) in [
        ("condition_id", json!(format!("0x{}", "04".repeat(32)))),
        ("payouts", json!([1000000, 1000000])),
        ("payouts", json!([-1, 1000001])),
        ("payouts", json!([1.0, 0])),
        ("payouts", Value::Null),
        ("resolved_block", json!(0)),
        ("transaction_hash", json!("")),
        ("log_index", json!("-1")),
        ("resolved_at", json!("")),
        ("resolution_source", json!("derived")),
        ("market_type", json!("ATOMIC_NEGRISK")),
        ("status", json!("unknown")),
    ] {
        let mut v = row();
        v["data"][0][key] = bad;
        assert!(parse(&v).is_err(), "{key}");
        assert!(
            parse_market_resolution(&serde_json::to_vec(&v).unwrap(), &market()).is_err(),
            "{key}"
        );
    }
    let mut v = row();
    v["data"] = json!([v["data"][0], v["data"][0]]);
    assert!(parse(&v).is_err());
    assert!(parse_resolution(&vec![b' '; BODY_LIMIT + 1], [3; 32]).is_err());
}
#[test]
fn optional_type_needs_bound_standard_binary_metadata_and_preserves_legacy_behavior() {
    let original = row();
    let mut v = original.clone();
    v["data"][0].as_object_mut().unwrap().remove("market_type");
    let expected = parse(&original).unwrap();
    for body in [v.clone(), {
        v["data"][0]["market_type"] = Value::Null;
        v.clone()
    }] {
        let bytes = serde_json::to_vec(&body).unwrap();
        assert!(parse(&body).is_err());
        assert_eq!(
            parse_market_resolution(&bytes, &market()).unwrap(),
            expected
        );
        for route in [Route::NegRiskCtf, Route::PositionManager] {
            let mut m = market();
            m.route = route;
            assert!(parse_market_resolution(&bytes, &m).is_err());
            // The explicit original contract remains available on these routes.
            assert_eq!(
                parse_market_resolution(&serde_json::to_vec(&original).unwrap(), &m).unwrap(),
                expected
            );
        }
        let mut m = market();
        m.labels.swap(0, 1);
        m.instruments.swap(0, 1);
        assert_eq!(parse_market_resolution(&bytes, &m).unwrap(), expected); // Payout order is unchanged.
        m.labels[0] = "Other".into();
        assert!(parse_market_resolution(&bytes, &m).is_err());
        m = market();
        m.instruments[0] = [0; 32];
        assert!(parse_market_resolution(&bytes, &m).is_err());
        m = market();
        m.instruments[0] = m.instruments[1];
        assert!(parse_market_resolution(&bytes, &m).is_err());
    }
    for bad in [
        json!(""),
        json!("binary"),
        json!("INCREMENTAL_NEGRISK"),
        json!("ATOMIC_NEGRISK"),
        json!(7),
    ] {
        v["data"][0]["market_type"] = bad;
        assert!(parse_market_resolution(&serde_json::to_vec(&v).unwrap(), &market()).is_err());
    }
}
#[test]
fn discovery_requires_exact_window_and_respects_metadata_token_order() {
    let mut v: Value =
        serde_json::from_str(include_str!("../../../fixtures/market_ctf_5m.json")).unwrap();
    let slug = "btc-updown-5m-1795850400";
    let decode = |v: &Value| {
        discover_market(
            &serde_json::to_vec(v).unwrap(),
            "https://gamma-api.polymarket.com",
            slug,
        )
    };
    let first = decode(&v).unwrap();
    let tokens: Value = serde_json::from_str(v["clobTokenIds"].as_str().unwrap()).unwrap();
    v["outcomes"] = json!(["Down", "Up"]);
    v["clobTokenIds"] = json!([tokens[1], tokens[0]]);
    let reversed = decode(&v).unwrap();
    assert_eq!(reversed.selected, 1);
    assert_eq!(reversed.instruments[1], first.instruments[0]);
    v["slug"] = json!("btc-updown-5m-1795850700");
    assert!(decode(&v).is_err());
}
#[test]
fn lifecycle_origins_and_paths_are_fixed_and_credential_free() {
    assert!(LifecycleClient::new(
        "https://gamma-api.polymarket.com",
        "https://data-api.polymarket.com"
    )
    .is_ok());
    for origin in [
        "https://evil.example",
        "https://data-api.polymarket.com:444",
        "https://data-api.polymarket.com:65536",
        "https://name@data-api.polymarket.com",
        "https://data-api.polymarket.com/a",
        "http://data-api.polymarket.com",
    ] {
        assert!(LifecycleClient::new("https://gamma-api.polymarket.com", origin).is_err());
    }
    for slug in [
        "btc-updown-5m-301",
        "btc-updown-5m-0300",
        "btc-updown-5m-300?key=x",
        "../300",
    ] {
        assert!(LifecycleRequest::Discover { slug: slug.into() }
            .path()
            .is_err());
    }
    assert_eq!(
        LifecycleRequest::Discover {
            slug: "btc-updown-5m-300".into()
        }
        .path()
        .unwrap(),
        "/markets/slug/btc-updown-5m-300"
    );
}
#[test]
fn lifecycle_proxy_requires_an_explicit_numeric_loopback_and_public_tls_origins() {
    let gamma = "https://gamma-api.polymarket.com";
    let data = "https://data-api.polymarket.com";
    for proxy in [
        "http://127.0.0.1:7890",
        "http://[::1]:7890/",
        "http://127.0.0.1",
        "http://[::1]",
    ] {
        assert!(LifecycleClient::with_proxy(gamma, data, Some(proxy)).is_ok());
        assert!(LifecycleClient::with_proxy("http://127.0.0.1:7", data, Some(proxy)).is_err());
        assert!(LifecycleClient::with_proxy(gamma, "http://127.0.0.1:7", Some(proxy)).is_err());
    }
    for proxy in [
        "http://localhost:7890",
        "http://192.0.2.1:7890",
        "https://127.0.0.1:7890",
        "http://user:secret@127.0.0.1:7890",
        "http://127.0.0.1:7890/a",
        "http://127.0.0.1:7890?x=1",
        "http://127.0.0.1:7890#x",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:",
        "http://[::1]:65536",
    ] {
        assert!(
            LifecycleClient::with_proxy(gamma, data, Some(proxy)).is_err(),
            "{proxy}"
        );
    }
}
#[test]
fn captured_public_discovery_response_matches_the_live_parser_contract() {
    let m = discover_market(
        include_bytes!("../../../fixtures/paired/public-discovery.json"),
        "https://gamma-api.polymarket.com",
        "btc-updown-5m-1795879800",
    )
    .unwrap();
    assert_eq!(m.id, "7395379");
    assert!(m.active && m.accepting && m.order_book && !m.closed);
    assert_eq!(m.end_ns, 1_795_880_100_000_000_000);
}
#[test]
fn captured_public_result_binds_to_the_original_discovery_without_inventing_fields() {
    let m = discover_market(
        include_bytes!("../../../fixtures/paired/public-discovery.json"),
        "https://gamma-api.polymarket.com",
        "btc-updown-5m-1795879800",
    )
    .unwrap();
    let body = include_bytes!("../../../fixtures/paired/public-resolution.json");
    assert!(parse_resolution(body, m.condition).is_err());
    let result = parse_market_resolution(body, &m).unwrap().unwrap();
    assert_eq!(result.payouts_micros, [0, 1_000_000]);
    assert_eq!(result.at_ns, 1_795_880_130_000_000_000);
    assert!(result.at_ns >= m.end_ns);
    assert_eq!(result.block, 98_116_434);
    assert_eq!(result.log_index, 174);
    assert_eq!(
        hex::encode(pm_codec::sha256(body)),
        "818400f54bd7d49f4e76b854476856120580adceaaa0dc7a8d29f3ddbf23afb4"
    );
}
