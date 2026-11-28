//! L2 wire authentication is checked against an independent Python stdlib oracle.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "../../pm-engine/tests/common/clob.rs"]
mod clob;
use pm_types::{InstrumentId, Side};
use pm_venue::{fetch_trade_page, ApiCredentials, ExpectedOrder};
use serde_json::json;

#[test]
fn python_hmac_exact_headers_encoded_query_and_sanitized_projection() {
    let fixture = clob::fixture();
    let credentials =
        ApiCredentials::from_json(&serde_json::to_vec(&fixture["credentials"]).unwrap()).unwrap();
    let hash = format!("0x{}", "01".repeat(32));
    let wallet = fixture["credentials"]["address"].as_str().unwrap();
    let mut row = clob::row(&hash, wallet, "trade-1", "5");
    row["unknown_secret"] = fixture["credentials"].clone();
    let server = clob::Clob::new(vec![clob::page(vec![row], "LTE=")]);
    let expected = ExpectedOrder {
        hash: [1; 32],
        owner: credentials.owner(),
        wallet: [2; 20],
        instrument: InstrumentId::from_decimal_str("1234").unwrap(),
        side: Side::Buy,
    };
    let page = fetch_trade_page(
        &server.endpoint,
        &credentials,
        &expected,
        "ab+/==",
        1700000000,
    )
    .unwrap();
    assert!(page.next_cursor.is_none());
    assert_eq!(page.trades[0].transaction, Some([0x33; 32]));
    assert_eq!(page.trades[0].quantity_micros, 5_000_000);
    let calls = server.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with(&format!("GET /data/trades?maker_address={wallet}&asset_id=1234&next_cursor=ab%2B%2F%3D%3D HTTP/1.1\r\n")));
    for (key, value) in [
        ("poly_signature", fixture["signature"].as_str().unwrap()),
        ("poly_timestamp", "1700000000"),
        ("poly_api_key", credentials.owner()),
        (
            "poly_passphrase",
            fixture["credentials"]["passphrase"].as_str().unwrap(),
        ),
        ("poly_address", wallet),
    ] {
        assert!(calls[0].contains(&format!("{key}: {value}\r\n")));
    }
    let persisted = serde_json::to_string(&page).unwrap();
    for field in ["api_key", "api_secret", "passphrase"] {
        assert!(!persisted.contains(fixture["credentials"][field].as_str().unwrap()));
    }
    assert!(!persisted.contains("unknown_secret"));
}

#[test]
fn credentials_never_follow_redirects_or_escape_the_bound_origin_and_errors_are_redacted() {
    let fixture = clob::fixture();
    let credentials =
        ApiCredentials::from_json(&serde_json::to_vec(&fixture["credentials"]).unwrap()).unwrap();
    let expected = ExpectedOrder {
        hash: [1; 32],
        owner: credentials.owner(),
        wallet: [2; 20],
        instrument: InstrumentId::from_decimal_str("1234").unwrap(),
        side: Side::Buy,
    };
    for origin in [
        "https://example.com",
        "https://clob.polymarket.com.evil.test",
        "https://clob.polymarket.com/private",
        "https://clob.polymarket.com:444/",
        "http://clob.polymarket.com",
        "http://127.0.0.1:1/?secret=echo",
        "https://user@clob.polymarket.com",
    ] {
        assert!(fetch_trade_page(origin, &credentials, &expected, "MA==", 1700000000).is_err());
    }
    for (status, body) in [
        (301, fixture.to_string()),
        (401, fixture.to_string()),
        (
            200,
            "{\"status\":\"discovery-public-test-passphrase\"".into(),
        ),
    ] {
        let server = clob::Clob::new(vec![(status, body.clone())]);
        let error = fetch_trade_page(
            &server.endpoint,
            &credentials,
            &expected,
            "MA==",
            1700000000,
        )
        .unwrap_err()
        .to_string();
        assert!(!error.contains("discovery-public-test"));
        assert!(error.contains(&hex::encode(pm_codec::sha256(body.as_bytes()))));
        assert_eq!(server.calls().len(), 1);
    }
    for credentials in [
        json!({"secret-canary":true}),
        json!({"api_key":"a","api_secret":"secret-canary","passphrase":"x","address":"0x00"}),
    ] {
        let error = ApiCredentials::from_json(&serde_json::to_vec(&credentials).unwrap())
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains("secret-canary"));
    }
}
