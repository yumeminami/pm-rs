//! Official-shaped samples and adversarial schema/decimal changes.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
use pm_feeds::*;
use pm_types::InstrumentId;
use serde_json::{json, Value};

fn fixture(position: bool) -> Value {
    serde_json::from_str(if position {
        include_str!("../../../fixtures/market_position_5m.json")
    } else {
        include_str!("../../../fixtures/market_ctf_5m.json")
    })
    .unwrap()
}
fn array(value: &Value) -> Vec<String> {
    if let Some(text) = value.as_str() {
        serde_json::from_str(text).unwrap()
    } else {
        serde_json::from_value(value.clone()).unwrap()
    }
}
fn binding(body: &Value) -> MarketBinding {
    let ids = array(
        &body[if body["version"] == "v2" {
            "positionIds"
        } else {
            "clobTokenIds"
        }],
    );
    MarketBinding::new(
        "https://gamma-api.polymarket.com",
        body["id"].as_str().unwrap(),
        "Up",
        InstrumentId::from_decimal_str(&ids[0]).unwrap().bytes(),
    )
    .unwrap()
}
fn parse(value: &Value, binding: &MarketBinding) -> Result<MarketData> {
    parse_market(&serde_json::to_vec(value).unwrap(), binding)
}
#[test]
fn public_samples_preserve_the_version_route_and_closed_time_precision() {
    for position in [false, true] {
        let body = fixture(position);
        let binding = binding(&body);
        let data = parse(&body, &binding).unwrap();
        assert_eq!(
            data.route,
            if position {
                Route::PositionManager
            } else {
                Route::Ctf
            }
        );
        assert_eq!(data.tick_pips, 10);
        assert_eq!(data.minimum_micros, 5_000_000);
        assert_eq!(data.prices_micros, [1_000_000, 0]);
        assert!(data.closed && !data.accepting);
        assert_eq!(
            data.closed_at_ns,
            Some(if position {
                1_795_709_757_166_918_000
            } else {
                1_795_850_717_000_000_000
            })
        );
        assert_eq!(data.core(&binding).is_ok(), !position); // XRP has no approved fence policy.
    }
}
#[test]
fn array_shapes_can_mix_and_outcome_order_never_reverses_the_selected_instrument() {
    for position in [false, true] {
        let original = fixture(position);
        let binding = binding(&original);
        let expected = parse(&original, &binding).unwrap();
        let fields = [
            "outcomes",
            "outcomePrices",
            if position {
                "positionIds"
            } else {
                "clobTokenIds"
            },
        ];
        for mask in 0..8 {
            let mut body = original.clone();
            for (i, field) in fields.iter().enumerate() {
                let values = array(&original[field]);
                body[*field] = if mask & (1 << i) == 0 {
                    json!(values)
                } else {
                    json!(serde_json::to_string(&values).unwrap())
                };
            }
            assert_eq!(parse(&body, &binding).unwrap(), expected);
        }
        let mut body = original.clone();
        for field in fields {
            let mut values = array(&body[field]);
            values.reverse();
            body[field] = json!(values);
        }
        let reversed = parse(&body, &binding).unwrap();
        assert_eq!(reversed.selected, 1);
        assert_eq!(reversed.instruments[1], binding.instrument);
    }
}
#[test]
fn identifiers_follow_version_even_when_both_fields_are_present() {
    for position in [false, true] {
        let mut body = fixture(position);
        let binding = binding(&body);
        let ignored = if position {
            "clobTokenIds"
        } else {
            "positionIds"
        };
        body[ignored] = json!(["777", "888"]);
        assert!(parse(&body, &binding).is_ok());
        let selected = if position {
            "positionIds"
        } else {
            "clobTokenIds"
        };
        body[selected] = Value::Null;
        assert!(parse(&body, &binding).is_err());
    }
}
#[test]
fn missing_null_empty_unknown_or_ambiguous_fields_never_default_to_valid_rules() {
    let source = fixture(false);
    let binding = binding(&source);
    for field in [
        "id",
        "slug",
        "conditionId",
        "version",
        "outcomes",
        "outcomePrices",
        "clobTokenIds",
        "negRisk",
        "orderPriceMinTickSize",
        "orderMinSize",
        "endDate",
        "active",
        "closed",
        "acceptingOrders",
        "enableOrderBook",
    ] {
        for value in [None, Some(Value::Null), Some(json!("")), Some(json!([]))] {
            let mut body = source.clone();
            if let Some(value) = value {
                body[field] = value;
            } else {
                body.as_object_mut().unwrap().remove(field);
            }
            assert!(parse(&body, &binding).is_err(), "{field}");
        }
    }
    for (field, value) in [
        ("version", json!("v3")),
        ("outcomes", json!(["Up", "Up"])),
        ("clobTokenIds", json!(["1234", "1234"])),
        ("outcomePrices", json!(["1.01", "0"])),
        ("conditionId", json!("0x00")),
        ("endDate", json!("2026-02-30T01:00:00Z")),
    ] {
        let mut body = source.clone();
        body[field] = value;
        assert!(parse(&body, &binding).is_err());
    }
    for null in [false, true] {
        let mut body = source.clone();
        if null {
            body["closedTime"] = Value::Null;
        } else {
            body.as_object_mut().unwrap().remove("closedTime");
        }
        assert_eq!(parse(&body, &binding).unwrap().closed_at_ns, None);
    }
}
#[test]
fn exact_numeric_lexemes_dates_and_duplicate_keys_are_checked() {
    let source = fixture(false);
    let binding = binding(&source);
    let bytes = serde_json::to_string(&source).unwrap();
    for value in ["0.0010000000000000000001", "1e-3", "0.00001", "0", "null"] {
        let mutated = bytes.replace(
            "\"orderPriceMinTickSize\":0.001",
            &format!("\"orderPriceMinTickSize\":{value}"),
        );
        assert_ne!(mutated, bytes);
        assert!(parse_market(mutated.as_bytes(), &binding).is_err());
    }
    let duplicate = bytes.replacen('{', "{\"version\":\"v2\",", 1);
    assert!(parse_market(duplicate.as_bytes(), &binding).is_err());
    for date in [
        "2026-11-28",
        "2026-11-28T07:25:00",
        "2026-11-28T07:25:60Z",
        "2026-11-28T07:25:00.1234567891Z",
        "1969-12-31T23:59:59Z",
    ] {
        let mut body = source.clone();
        body["endDate"] = json!(date);
        assert!(parse(&body, &binding).is_err(), "{date}");
    }
    for date in [
        "2026-11-28T07:25:00Z",
        "2026-11-28 07:25:00+00",
        "2026-11-28T08:25:00+01:00",
    ] {
        let mut body = source.clone();
        body["endDate"] = json!(date);
        assert_eq!(
            parse(&body, &binding).unwrap().end_ns,
            1_795_850_700_000_000_000
        );
    }
}
#[test]
fn arbitrary_bytes_are_bounded_errors_without_panics() {
    let binding = binding(&fixture(false));
    let mut seed = 0x1234_5678u32;
    for length in 0..512 {
        let bytes: Vec<u8> = (0..length)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed.to_le_bytes()[0]
            })
            .collect();
        let _ = parse_market(&bytes, &binding);
    }
    assert!(parse_market(&vec![b' '; BODY_LIMIT + 1], &binding).is_err());
}
