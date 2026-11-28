//! Fixtures use the documented CLOB shapes, with distinct maker/taker economics.
//! No test calls a live account or derives charged fees from a fee-rate hint.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use pm_ledger::Settlement;
use pm_types::{InstrumentId, Side};
use pm_venue::{parse_trades, ExpectedOrder};
use serde_json::{json, Value};

fn expected(side: Side) -> ExpectedOrder<'static> {
    ExpectedOrder {
        hash: [1; 32],
        owner: "our-api-owner",
        wallet: [2; 20],
        instrument: InstrumentId::from_decimal_str("1234").unwrap(),
        side,
    }
}
fn row() -> Value {
    json!({ "id":"trade-1", "taker_order_id":format!("0x{}",hex::encode([1;32])),
        "market":format!("0x{}",hex::encode([3;32])), "asset_id":"1234", "side":"BUY",
        "size":"2.5", "price":"0.40", "status":"TRADE_STATUS_MATCHED", "match_time":"1700000000",
        "owner":"our-api-owner", "maker_address":format!("0x{}",hex::encode([2;20])),
        "trader_side":"TAKER", "maker_orders":[] })
}
fn page(rows: Value) -> Value {
    json!({"limit":100,"count":rows.as_array().unwrap().len(),"next_cursor":"LTE=","data":rows})
}
fn parse(body: &Value, side: Side) -> pm_venue::Result<pm_venue::TradePage> {
    parse_trades(&serde_json::to_vec(body).unwrap(), &expected(side))
}

#[test]
fn taker_fill_uses_actual_price_and_leaves_missing_fees_unresolved() {
    let result = parse(&page(json!([row()])), Side::Buy).unwrap();
    assert!(result.next_cursor.is_none());
    assert_eq!(result.fills.len(), 1);
    let fill = &result.fills[0];
    assert_eq!(fill.price.pips(), 4000);
    assert_eq!(fill.quantity.micros(), 2_500_000);
    assert_eq!(fill.settlement, Settlement::Provisional);
    assert_eq!(fill.fee_rate_hint, None);
    let mut input = row();
    input["fee_rate_bps"] = json!("0");
    let filled = parse(&page(json!([input])), Side::Buy).unwrap();
    assert_eq!(filled.fills[0].fee_rate_hint.as_deref(), Some("0"));
    // Even an explicit zero rate is only a hint, not evidence of zero fees.
}

#[test]
fn maker_allocation_never_inherits_the_takers_quantity_side_or_instrument() {
    let mut input = row();
    input["taker_order_id"] = json!(format!("0x{}", hex::encode([9; 32])));
    input["trader_side"] = json!("MAKER");
    input["owner"] = json!("someone-else");
    input["side"] = json!("BUY");
    input["size"] = json!("100");
    input["asset_id"] = json!("9876");
    let maker = json!({"order_id":format!("0x{}",hex::encode([1;32])),"owner":"our-api-owner",
        "maker_address":format!("0x{}",hex::encode([2;20])),"asset_id":"1234","side":"SELL",
        "matched_amount":"1.23","price":"0.60","fee_rate_bps":"0"});
    let mut other = maker.clone();
    other["order_id"] = json!(format!("0x{}", hex::encode([8; 32])));
    other["matched_amount"] = json!("98.77");
    input["maker_orders"] = json!([other, maker.clone()]);
    let result = parse(&page(json!([input.clone()])), Side::Sell).unwrap();
    assert_eq!(result.fills.len(), 1);
    assert_eq!(result.fills[0].quantity.micros(), 1_230_000);
    assert_eq!(result.fills[0].side, Side::Sell);
    assert_eq!(result.fills[0].price.pips(), 6000);
    input["maker_orders"].as_array_mut().unwrap().push(maker);
    assert!(parse(&page(json!([input])), Side::Sell).is_err());
}

#[test]
fn every_known_status_maps_to_a_generic_settlement_state() {
    for (wire, state) in [
        ("MATCHED", Settlement::Provisional),
        ("MINED", Settlement::Provisional),
        ("RETRYING", Settlement::Provisional),
        ("MATCHED_NOT_BROADCASTED", Settlement::Provisional),
        ("CONFIRMED", Settlement::Final),
        ("FAILED", Settlement::Reversed),
    ] {
        for spelling in [wire.to_owned(), format!("TRADE_STATUS_{wire}")] {
            let mut input = row();
            input["status"] = json!(spelling);
            assert_eq!(
                parse(&page(json!([input])), Side::Buy).unwrap().fills[0].settlement,
                state
            );
        }
    }
    for status in [
        "confirmed",
        "SETTLED",
        "TRADE_STATUS_UNKNOWN",
        "MATCHED_EXTRA",
    ] {
        let mut input = row();
        input["status"] = json!(status);
        assert!(parse(&page(json!([input])), Side::Buy).is_err());
    }
}

#[test]
fn ownership_economics_and_input_bounds_fail_as_a_whole_page() {
    for (field, bad) in [
        ("owner", "other-owner"),
        ("maker_address", "0x00"),
        ("asset_id", "4321"),
        ("side", "SELL"),
        ("size", "0"),
        ("size", "1e2"),
        ("price", "1.00"),
        ("match_time", "-1"),
        ("id", "../trade"),
        ("fee_rate_bps", "NaN"),
        ("trader_side", "OTHER"),
    ] {
        let mut invalid = row();
        invalid[field] = json!(bad);
        assert!(
            parse(&page(json!([row(), invalid])), Side::Buy).is_err(),
            "{field}"
        );
    }
    let mut input = page(json!([row()]));
    input["count"] = json!(2);
    assert!(parse(&input, Side::Buy).is_err());
    input["count"] = json!(1);
    input["limit"] = json!(0);
    assert!(parse(&input, Side::Buy).is_err());
    input["limit"] = json!(100);
    input["next_cursor"] = json!("next&owner=other");
    assert!(parse(&input, Side::Buy).is_err());
    assert!(parse_trades(&vec![b' '; 1_048_577], &expected(Side::Buy)).is_err());
    assert!(parse_trades(
        br#"{"limit":100,"limit":100,"count":0,"next_cursor":"LTE=","data":[]}"#,
        &expected(Side::Buy)
    )
    .is_err());
}

#[test]
fn unrelated_orders_are_filtered_and_pagination_is_not_silently_completed() {
    let mut other = row();
    other["taker_order_id"] = json!(format!("0x{}", hex::encode([4; 32])));
    let mut input = page(json!([other]));
    input["next_cursor"] = json!("MTAw");
    let result = parse(&input, Side::Buy).unwrap();
    assert!(result.fills.is_empty());
    assert_eq!(result.next_cursor.as_deref(), Some("MTAw"));
    assert!(parse(&page(json!([row(), row()])), Side::Buy).is_err());
}

#[test]
fn transaction_hash_is_optional_until_available_but_never_guessed_or_truncated() {
    for value in [
        Value::Null,
        json!(""),
        json!(format!("0x{}", "00".repeat(32))),
    ] {
        let mut input = row();
        input["transaction_hash"] = value;
        assert_eq!(
            parse(&page(json!([input])), Side::Buy).unwrap().fills[0].transaction,
            None
        );
    }
    let mut input = row();
    input["transaction_hash"] = json!(format!("0x{}", "ab".repeat(32)));
    assert_eq!(
        parse(&page(json!([input.clone()])), Side::Buy)
            .unwrap()
            .fills[0]
            .transaction,
        Some([0xab; 32])
    );
    for bad in ["0x12", "0x+1", "not-a-hash"] {
        input["transaction_hash"] = json!(bad);
        assert!(parse(&page(json!([input.clone()])), Side::Buy).is_err());
    }
}
