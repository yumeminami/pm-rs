//! Read-only account discovery. Listing a live order does not reconcile it.
use crate::{
    discovery::{cursor_valid, encoded_cursor},
    http, order_wire, require, ApiCredentials, Error, Result,
};
use pm_types::{Micros, Price, Qty};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const PATH: &str = "/data/orders";
const END_CURSOR: &str = "LTE=";
const PAGE_BYTES: usize = 2_097_152;
const PAGE_ORDERS: usize = 1000;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenOrdersQuery {
    pub market: Option<String>,
    pub asset_id: Option<String>,
    pub cursor: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct OpenOrder {
    pub id: String,
    pub market: String,
    #[serde(alias = "token_id")]
    pub asset_id: String,
    pub maker_address: String,
    pub status: String,
    pub side: String,
    pub order_type: String,
    pub price: String,
    pub original_size: String,
    pub size_matched: String,
}

#[derive(Serialize)]
pub struct OpenOrdersPage {
    pub next_cursor: Option<String>,
    pub orders: Vec<OpenOrder>,
}

#[derive(Deserialize)]
struct AccountOrder {
    owner: String,
    #[serde(flatten)]
    order: OpenOrder,
}

fn market_id(value: &str) -> Result<String> {
    let digits = value.strip_prefix("0x").ok_or(Error::Field("market ID"))?;
    require(digits.bytes().all(|b| b.is_ascii_hexdigit()), "market ID")?;
    match digits.len() {
        64 => Ok(value.to_ascii_lowercase()),
        62 if digits.starts_with("01") || digits.starts_with("02") => {
            Ok(format!("{}00", value.to_ascii_lowercase()))
        }
        _ => Err(Error::Field("market ID")),
    }
}

fn asset_key(value: &str) -> Result<[u8; 32]> {
    let key = if let Some(digits) = value.strip_prefix("0x") {
        require((1..=64).contains(&digits.len()), "asset ID")?;
        crate::receipts::bytes(&format!("0x{digits:0>64}"))?
    } else {
        order_wire::word(value)?
    };
    require(key != [0; 32], "asset ID")?;
    Ok(key)
}

pub(crate) async fn read(
    endpoint: &http::Endpoint,
    credentials: &ApiCredentials,
    query: &OpenOrdersQuery,
    timestamp: u64,
) -> Result<OpenOrdersPage> {
    let market = query.market.as_deref().map(market_id).transpose()?;
    let mut params = Vec::new();
    if let Some(market) = &market {
        params.push(format!("market={market}"));
    }
    let asset = if let Some(value) = &query.asset_id {
        require(market.is_some(), "asset_id requires market")?;
        let key = asset_key(value)?;
        params.push(format!("asset_id={value}"));
        Some(key)
    } else {
        None
    };
    if let Some(cursor) = &query.cursor {
        require(cursor_valid(cursor) && cursor != END_CURSOR, "page cursor")?;
        params.push(format!("next_cursor={}", encoded_cursor(cursor)));
    }
    let uri = if params.is_empty() {
        PATH.into()
    } else {
        format!("{PATH}?{}", params.join("&"))
    };
    let request = credentials.request(&endpoint.authority, "GET", &uri, timestamp, Vec::new())?;
    let reply = http::request(endpoint, &http::tls()?, request, PAGE_BYTES).await?;
    let redacted = |class| Error::AuthenticatedReply {
        status: reply.status,
        length: reply.body.len(),
        sha256: pm_codec::sha256(&reply.body),
        class,
    };
    if reply.status != 200 {
        return Err(redacted("open orders HTTP status"));
    }
    project(
        &reply.body,
        credentials.owner(),
        market.as_deref(),
        asset,
        query.cursor.as_deref(),
    )
    .map_err(|_| redacted("invalid open orders page"))
}

fn project(
    body: &[u8],
    owner: &str,
    market: Option<&str>,
    asset: Option<[u8; 32]>,
    cursor: Option<&str>,
) -> Result<OpenOrdersPage> {
    #[derive(Deserialize)]
    struct Response {
        count: Option<usize>,
        next_cursor: Option<String>,
        data: Vec<AccountOrder>,
    }
    let page: Response =
        serde_json::from_slice(body).map_err(|_| Error::Field("order page schema"))?;
    require(
        page.data.len() <= PAGE_ORDERS && page.count.is_none_or(|count| count == page.data.len()),
        "open order count",
    )?;
    let next_cursor = page
        .next_cursor
        .filter(|next| !next.is_empty() && next != END_CURSOR);
    require(
        next_cursor
            .as_deref()
            .is_none_or(|next| cursor_valid(next) && cursor != Some(next)),
        "next page cursor",
    )?;
    let mut seen = BTreeSet::new();
    let mut orders = Vec::with_capacity(page.data.len());
    for row in page.data {
        let mut order = row.order;
        order.id = order_wire::hash(&order.id)?;
        order.market = market_id(&order.market)?;
        let order_asset = asset_key(&order.asset_id)?;
        require(
            row.owner == owner
                && market.is_none_or(|market| order.market == market)
                && asset.is_none_or(|asset| order_asset == asset)
                && seen.insert(order.id.clone()),
            "order page identity",
        )?;
        let maker = crate::receipts::bytes::<20>(&order.maker_address)?;
        order.maker_address = format!("0x{}", hex::encode(maker));
        require(
            maker != [0; 20]
                && order.status == "LIVE"
                && matches!(order.side.as_str(), "BUY" | "SELL")
                && matches!(order.order_type.as_str(), "GTC" | "GTD" | "FOK" | "FAK"),
            "open order fields",
        )?;
        Price::from_decimal_str(&order.price).map_err(|_| Error::Field("open order price"))?;
        let size = Qty::from_decimal_str(&order.original_size)
            .map_err(|_| Error::Field("open order size"))?;
        let matched = Micros::from_decimal_str(&order.size_matched)
            .map_err(|_| Error::Field("open order matched size"))?;
        require(matched.micros() <= size.micros(), "open order overfill")?;
        orders.push(order);
    }
    Ok(OpenOrdersPage {
        next_cursor,
        orders,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    const OWNER: &str = "fixture-api-owner";

    fn order(market: &str) -> Value {
        json!({
            "id": format!("0x{}", "12".repeat(32)), "market": market,
            "asset_id": "1234", "status": "LIVE", "side": "BUY",
            "order_type": "GTC", "owner": OWNER, "maker_address": format!("0x{}", "bb".repeat(20)),
            "price": "0.49", "original_size": "15", "size_matched": "2.35",
            "associate_trades": ["fixture-unknown-field"]
        })
    }

    #[test]
    fn sends_filtered_get_with_sdk_signature_and_projects_partial_order() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let market = format!("0x{}", "01".repeat(32));
        let body = json!({"next_cursor": "MTY=", "data": [order(&market)]}).to_string();
        let query = OpenOrdersQuery {
            market: Some(market.clone()),
            asset_id: Some("1234".into()),
            cursor: Some("MA+/=".into()),
        };
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let lines: Vec<_> = BufReader::new(&stream)
                .lines()
                .map_while(std::io::Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            assert_eq!(
                lines.first(),
                Some(&format!(
                "GET /data/orders?market={market}&asset_id=1234&next_cursor=MA%2B%2F%3D HTTP/1.1"
            ))
            );
            // Generated with polymarket-client 0.20.1 for GET /data/orders.
            assert!(lines.iter().any(|line| line
                == concat!(
                    "poly_signature: ",
                    "OTb7TZ-qyDNQdHEgjh8gGI7o-npGbA1JJPUlmPP8KOM="
                )));
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let auth = json!({"api_key": OWNER, "api_secret": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "passphrase":"fixture-passphrase", "address": format!("0x{}", "aa".repeat(20))});
        let credentials = ApiCredentials::from_json(auth.to_string().as_bytes()).unwrap();
        let client = crate::ClobClient::new(&origin, credentials).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let page = runtime
            .block_on(client.open_orders(&query, 1_800_000_000))
            .unwrap();
        server.join().unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("MTY="));
        assert_eq!(page.orders[0].size_matched, "2.35");
        let output = serde_json::to_string(&page).unwrap();
        assert!(!output.contains(OWNER) && !output.contains("fixture-unknown-field"));
    }

    #[test]
    fn rejects_cross_account_rows_wrong_filters_duplicate_ids_and_looping_cursors() {
        let market = format!("0x{}", "02".repeat(32));
        let valid = order(&market);
        let page = |rows, cursor| json!({"next_cursor": cursor, "data": rows}).to_string();
        let valid_page = page(vec![valid.clone()], END_CURSOR);
        assert!(project(valid_page.as_bytes(), "another-owner", None, None, None).is_err());
        assert!(project(
            valid_page.as_bytes(),
            OWNER,
            Some("wrong market"),
            None,
            None
        )
        .is_err());
        assert!(project(valid_page.as_bytes(), OWNER, None, Some([1; 32]), None).is_err());
        let looping = page(vec![valid.clone()], "MA==");
        assert!(project(looping.as_bytes(), OWNER, None, None, Some("MA==")).is_err());
        let duplicate = page(vec![valid.clone(), valid], END_CURSOR);
        assert!(project(duplicate.as_bytes(), OWNER, None, None, None).is_err());
        let projected = project(
            valid_page.as_bytes(),
            OWNER,
            Some(&market),
            Some(asset_key("0x4d2").unwrap()),
            None,
        )
        .unwrap();
        assert!(projected.next_cursor.is_none());
        let empty = project(
            br#"{"count":0,"next_cursor":"","data":[]}"#,
            OWNER,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(empty.next_cursor.is_none() && empty.orders.is_empty());
        assert!(project(br#"{"count":1,"data":[]}"#, OWNER, None, None, None).is_err());
    }
}
