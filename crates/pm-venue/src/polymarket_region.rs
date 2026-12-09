//! Public IP check for Polymarket CLOB startup. Account authorization is separate.
use crate::{http, require, Error, Result};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
pub struct PolymarketRegion {
    country: String,
    blocked: bool,
}

fn api_region(reply: http::Reply) -> Result<PolymarketRegion> {
    require(
        reply.status == 200,
        "Polymarket geographic status unavailable",
    )?;
    let region: PolymarketRegion = serde_json::from_slice(&reply.body)
        .map_err(|_| Error::Field("Polymarket geographic status schema"))?;
    require(
        region.country.len() == 2 && region.country.bytes().all(|b| b.is_ascii_uppercase()),
        "Polymarket geographic country unavailable",
    )?;
    // Polymarket explicitly lists IE as frontend close-only with API access.
    // The authenticated CLOB must still confirm the account can open positions.
    // https://docs.polymarket.com/api-reference/geoblock
    require(
        !region.blocked || region.country == "IE",
        "Polymarket geographic status blocks API startup",
    )?;
    Ok(region)
}

pub fn polymarket_api_region() -> Result<PolymarketRegion> {
    let endpoint = http::Endpoint::parse("https://polymarket.com/api/geoblock")?;
    let request = Request::builder()
        .method("GET")
        .uri(&endpoint.path)
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .body(Full::new(Bytes::new()))
        .map_err(|_| Error::Field("Polymarket geographic request"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("Polymarket geographic runtime"))?;
    api_region(runtime.block_on(http::request(&endpoint, &http::tls()?, request, 4096))?)
}

#[test]
fn documented_ireland_frontend_only_status_requires_later_account_check() {
    assert!(api_region(http::Reply {
        status: 200,
        body: br#"{"country":"IE","blocked":true,"ip":"192.0.2.1"}"#.to_vec(),
    })
    .is_ok());
    for (status, body) in [
        (200, r#"{"country":"US","blocked":true}"#),
        (200, r#"{"country":"IE"}"#),
        (200, r#"{"country":"","blocked":false}"#),
        (403, r#"{"country":"IE","blocked":true}"#),
    ] {
        assert!(api_region(http::Reply {
            status,
            body: body.as_bytes().to_vec()
        })
        .is_err());
    }
}
