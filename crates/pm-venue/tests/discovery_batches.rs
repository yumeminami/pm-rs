//! Shared reads must retain exact single-order allocation and wire evidence.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "../../pm-engine/tests/common/clob.rs"]
mod clob;
use pm_types::{InstrumentId, Side};
use pm_venue::{
    fetch_market_asset_trades, fetch_trade_pages, parse_trades, ApiCredentials, ExpectedOrder,
    TradeStage,
};
use serde_json::json;

fn credentials() -> ApiCredentials {
    ApiCredentials::from_json(&serde_json::to_vec(&clob::fixture()["credentials"]).unwrap())
        .unwrap()
}
fn order(credentials: &ApiCredentials, id: u64) -> ExpectedOrder<'_> {
    ExpectedOrder {
        hash: pm_codec::sha256(&id.to_be_bytes()),
        owner: credentials.owner(),
        wallet: [2; 20],
        instrument: InstrumentId::from_decimal_str("1234").unwrap(),
        side: Side::Buy,
    }
}

#[test]
fn condition_scope_discovers_both_maker_fills_with_exact_share_counts() {
    let credentials = credentials();
    let order = order(&credentials, 18);
    let condition = [3; 32];
    let market = format!("0x{}", hex::encode(condition));
    let wallet = format!("0x{}", hex::encode(order.wallet));
    let order_hash = format!("0x{}", hex::encode(order.hash));
    let row = |id, taker_asset, quantity, price| {
        let mut row = clob::row(&format!("0x{}", "ab".repeat(32)), &wallet, id, "6.172407");
        row["market"] = json!(market);
        row["asset_id"] = json!(taker_asset);
        row["trader_side"] = json!("MAKER");
        row["status"] = json!("CONFIRMED");
        row["maker_orders"] = json!([{
            "order_id":order_hash, "maker_address":wallet, "owner":credentials.owner(),
            "asset_id":"1234", "side":"BUY", "matched_amount":quantity, "price":price,
            "fee_rate_bps":""
        }]);
        row
    };
    let same_side = row("same-side", "1234", "4.81", "0.13");
    let cross_side = row("cross-side", "5678", "4.002407", "0.1300000224864688");
    let server = clob::Clob::new(vec![
        clob::page(vec![same_side, cross_side], "LTE="),
        clob::page(
            vec![row("bad-price", "5678", "4.002407", "0.13003")],
            "LTE=",
        ),
    ]);
    let read = |market| {
        fetch_market_asset_trades(
            &server.endpoint,
            &credentials,
            order.wallet,
            order.instrument,
            market,
            "MA==",
            1700000000,
        )
    };
    let page = read(condition).unwrap();
    assert!(read(condition).is_err());
    assert_eq!(page.next_cursor, None);
    assert_eq!(page.allocations.len(), 2);
    assert_eq!(
        page.allocations
            .iter()
            .map(|a| a.trade.quantity_micros)
            .sum::<i64>(),
        8_812_407
    );
    for a in page.allocations {
        assert_eq!(a.instrument, order.instrument.bytes());
        assert_eq!(a.order_hash, order.hash);
        assert_eq!(a.trade.stage, TradeStage::Confirmed);
        assert_eq!(a.trade.price_pips, 1300);
    }
    assert!(server.calls()[0].starts_with(&format!(
        "GET /data/trades?maker_address={wallet}&market={market}&next_cursor=MA%3D%3D HTTP/1.1\r\n"
    )));
}

#[test]
fn one_authenticated_read_matches_independent_single_order_projections() {
    let credentials = credentials();
    let mut orders: Vec<_> = (1..=4).map(|id| order(&credentials, id)).collect();
    orders[1].side = Side::Sell;
    orders[2].side = Side::Sell;
    let wallet = format!("0x{}", hex::encode([2; 20]));
    let hash = |i: usize| format!("0x{}", hex::encode(orders[i].hash));
    let taker = clob::row(&hash(0), &wallet, "our-taker", "5");
    let mut maker = clob::row(
        &format!("0x{}", "ff".repeat(32)),
        &wallet,
        "shared-maker-row",
        "9",
    );
    maker["owner"] = json!("unrelated-taker-owner");
    maker["trader_side"] = json!("MAKER");
    maker["maker_orders"] = json!([
        {"order_id":hash(1),"owner":credentials.owner(),"maker_address":wallet,"asset_id":"1234","side":"SELL","matched_amount":"2","price":"0.4"},
        {"order_id":hash(2),"owner":credentials.owner(),"maker_address":wallet,"asset_id":"1234","side":"SELL","matched_amount":"7","price":"0.4"}
    ]);
    let unrelated = clob::row(
        &format!("0x{}", "fe".repeat(32)),
        &wallet,
        "other-order",
        "1",
    );
    let response = clob::page(vec![taker, maker, unrelated], "LTE=");
    let body = response.1.clone();
    let server = clob::Clob::new(vec![response]);
    let pages =
        fetch_trade_pages(&server.endpoint, &credentials, &orders, "MA==", 1700000000).unwrap();
    assert_eq!(pages.len(), 4);
    for (expected, page) in orders.iter().zip(&pages) {
        let reference = parse_trades(body.as_bytes(), expected).unwrap();
        assert_eq!(page.next_cursor, reference.next_cursor);
        assert_eq!(page.trades.len(), reference.fills.len());
        assert_eq!(page.order_hash, expected.hash);
        assert_eq!(page.response_sha256, pm_codec::sha256(body.as_bytes()));
        assert_eq!(page.response_len, body.len());
        for (actual, fill) in page.trades.iter().zip(reference.fills) {
            assert_eq!(actual.trade_id, fill.trade_id);
            assert_eq!(actual.transaction, fill.transaction);
            assert_eq!(actual.quantity_micros, fill.quantity.micros());
            assert_eq!(actual.price_pips, fill.price.pips());
            assert_eq!(actual.match_time, fill.match_time.seconds());
            assert_eq!(actual.stage, TradeStage::Pending);
        }
    }
    assert_eq!(pages[1].trades[0].quantity_micros, 2_000_000);
    assert_eq!(pages[2].trades[0].quantity_micros, 7_000_000);
    assert!(pages[3].trades.is_empty());
    let calls = server.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with(&format!(
        "GET /data/trades?maker_address={wallet}&asset_id=1234&next_cursor=MA%3D%3D HTTP/1.1\r\n"
    )));
    assert!(calls[0].contains(&format!(
        "poly_signature: {}\r\n",
        clob::fixture()["signature"].as_str().unwrap()
    )));
    let persisted = serde_json::to_string(&pages).unwrap();
    for field in ["api_key", "api_secret", "passphrase"] {
        assert!(!persisted.contains(clob::fixture()["credentials"][field].as_str().unwrap()));
    }
    assert!(!persisted.contains("unknown_secret"));
}

#[test]
fn invalid_membership_and_scope_are_rejected_before_network_io() {
    let credentials = credentials();
    let server = clob::Clob::new(Vec::new());
    for case in 0..9 {
        let mut orders = vec![order(&credentials, 1), order(&credentials, 2)];
        match case {
            0 => orders.clear(),
            1 => orders = (1..=513).map(|id| order(&credentials, id)).collect(),
            2 => orders[1].hash = orders[0].hash,
            3 => orders[1].hash = [0; 32],
            4 => orders[1].wallet = [0; 20],
            5 => orders[1].wallet = [3; 20],
            6 => orders[1].owner = "wrong-owner",
            7 => orders[1].instrument = InstrumentId::from_decimal_str("5678").unwrap(),
            _ => orders[0].wallet = [0; 20],
        }
        assert!(
            fetch_trade_pages(&server.endpoint, &credentials, &orders, "MA==", 1700000000).is_err()
        );
    }
    assert!(server.calls().is_empty());
}

#[test]
fn bad_selected_row_rejects_whole_batch_and_redacts_error() {
    let credentials = credentials();
    let orders = vec![order(&credentials, 1), order(&credentials, 2)];
    for case in 0..6 {
        let row = |i: usize| {
            clob::row(
                &format!("0x{}", hex::encode(orders[i].hash)),
                &format!("0x{}", hex::encode([2; 20])),
                &format!("trade-{i}"),
                "1",
            )
        };
        let mut rows = vec![row(0), row(1)];
        match case {
            0 => rows[1]["owner"] = json!("secret-canary"),
            1 => rows[1]["maker_address"] = json!(format!("0x{}", "03".repeat(20))),
            2 => rows[1]["asset_id"] = json!("5678"),
            3 => rows[1]["side"] = json!("SELL"),
            4 => rows.push(row(1)),
            _ => rows[1]["size"] = json!("secret-canary"),
        }
        let response = clob::page(rows, "LTE=");
        let digest = pm_codec::sha256(response.1.as_bytes());
        let server = clob::Clob::new(vec![response]);
        let error = fetch_trade_pages(&server.endpoint, &credentials, &orders, "MA==", 1700000000)
            .unwrap_err()
            .to_string();
        assert!(!error.contains("secret-canary"));
        assert!(!error.contains(credentials.owner()));
        assert!(error.contains(&hex::encode(digest)));
        assert_eq!(server.calls().len(), 1);
    }
}

#[test]
fn full_512_order_page_uses_one_request_and_preserves_every_allocation() {
    let credentials = credentials();
    let orders: Vec<_> = (1..=512).map(|id| order(&credentials, id)).collect();
    let rows: Vec<_> = orders
        .iter()
        .enumerate()
        .map(|(i, o)| {
            clob::row(
                &format!("0x{}", hex::encode(o.hash)),
                &format!("0x{}", hex::encode(o.wallet)),
                &format!("trade-{i}"),
                "1",
            )
        })
        .collect();
    let body =
        json!({"limit":1000,"count":rows.len(),"next_cursor":"LTE=","data":rows}).to_string();
    let server = clob::Clob::new(vec![(200, body)]);
    let started = std::time::Instant::now();
    let pages =
        fetch_trade_pages(&server.endpoint, &credentials, &orders, "MA==", 1700000000).unwrap();
    eprintln!(
        "512-order shared page: {} ms, {} HTTP request(s)",
        started.elapsed().as_millis(),
        server.calls().len()
    );
    assert_eq!(server.calls().len(), 1);
    assert_eq!(pages.len(), 512);
    for (i, page) in pages.iter().enumerate() {
        assert_eq!(page.trades.len(), 1);
        assert_eq!(page.trades[0].trade_id, format!("trade-{i}"));
        assert_eq!(page.trades[0].quantity_micros, 1_000_000);
    }
}
