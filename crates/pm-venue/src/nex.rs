//! Public Nex sandbox reads using the official TLS origin. See docs/STRATEGY_PORT.md.
use crate::{
    http, require, ApiCredentials, ClobClient, Error, Exchange, OpenOrdersPage, OpenOrdersQuery,
    Result,
};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use pm_types::{InstrumentId, Micros, Price, BOOK_SIDE_LIMIT};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use tokio_rustls::TlsConnector;

const ORIGIN: &str = "https://nex.preprod.defi.euw2.polymarket.sh";
const PUBLIC_IP: Ipv4Addr = Ipv4Addr::new(51, 24, 102, 79);
pub const NEX_AMOY_CHAIN_ID: u64 = 80_002;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NexRoute {
    Public,
    PrivateLink,
}

#[derive(Serialize)]
pub struct NexCheck {
    origin: &'static str,
    route: NexRoute,
    health_status: u16,
    book: Option<BookSummary>,
}

#[derive(Serialize)]
struct BookSummary {
    asset_id: String,
    tick_pips: u32,
    minimum_size_micros: i64,
    bid_levels: usize,
    ask_levels: usize,
}

#[derive(Deserialize)]
struct BookResponse {
    asset_id: String,
    tick_size: String,
    min_order_size: String,
    bids: Vec<Level>,
    asks: Vec<Level>,
}

#[derive(Deserialize)]
struct Level {
    price: String,
    size: String,
}

fn asset(value: &str) -> Result<InstrumentId> {
    require(!value.starts_with('0') && value.len() <= 78, "Nex asset ID")?;
    InstrumentId::from_decimal_str(value).map_err(|_| Error::Field("Nex asset ID"))
}

fn book_summary(body: &[u8], instrument: InstrumentId) -> Result<BookSummary> {
    let book: BookResponse = serde_json::from_slice(body).map_err(Error::Json)?;
    require(
        asset(&book.asset_id)? == instrument,
        "Nex book asset mismatch",
    )?;
    let tick = Price::from_decimal_str(&book.tick_size).map_err(|_| Error::Field("Nex tick"))?;
    let minimum = Micros::from_decimal_str(&book.min_order_size)
        .map_err(|_| Error::Field("Nex minimum size"))?;
    require(minimum.micros() > 0, "Nex minimum size")?;
    require(
        book.bids.len() <= BOOK_SIDE_LIMIT && book.asks.len() <= BOOK_SIDE_LIMIT,
        "Nex book level bound",
    )?;
    for level in book.bids.iter().chain(&book.asks) {
        Price::from_decimal_str(&level.price).map_err(|_| Error::Field("Nex book level price"))?;
        let size = Micros::from_decimal_str(&level.size)
            .map_err(|_| Error::Field("Nex book level size"))?;
        require(size.micros() > 0, "Nex book level size")?;
    }
    Ok(BookSummary {
        asset_id: book.asset_id,
        tick_pips: tick.pips(),
        minimum_size_micros: minimum.micros(),
        bid_levels: book.bids.len(),
        ask_levels: book.asks.len(),
    })
}

async fn get(
    endpoint: &http::Endpoint,
    tls: &TlsConnector,
    path: &'static str,
    uri: &str,
    limit: usize,
) -> Result<http::Reply> {
    let request = Request::get(uri)
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .body(Full::new(Bytes::new()))
        .map_err(|_| Error::Field("Nex request"))?;
    let reply = http::request(endpoint, tls, request, limit).await?;
    if reply.status != 200 {
        return Err(Error::NexResponse {
            path,
            status: reply.status,
        });
    }
    Ok(reply)
}

fn sandbox_endpoint(route: NexRoute) -> Result<http::Endpoint> {
    let mut endpoint = http::Endpoint::parse(ORIGIN)?;
    if matches!(route, NexRoute::Public) {
        endpoint.connect_ip = Some(PUBLIC_IP.into());
    }
    Ok(endpoint)
}

/// Verify health and optionally parse the public order book for a sandbox asset.
pub async fn check_nex(route: NexRoute, asset_id: Option<&str>) -> Result<NexCheck> {
    let endpoint = sandbox_endpoint(route)?;
    check_endpoint(&endpoint, route, asset_id).await
}

/// Fetch an order using sandbox credentials and the approved Nex route.
/// Keep the underlying authenticated client scoped to this read.
pub fn read_nex_order(
    route: NexRoute,
    credentials: ApiCredentials,
    order_hash: [u8; 32],
    timestamp: u64,
) -> Result<Exchange> {
    read_order_at(sandbox_endpoint(route)?, credentials, order_hash, timestamp)
}

fn read_order_at(
    endpoint: http::Endpoint,
    credentials: ApiCredentials,
    order_hash: [u8; 32],
    timestamp: u64,
) -> Result<Exchange> {
    ClobClient::from_endpoint(endpoint, credentials).get(order_hash, timestamp)
}

/// Fetch one open-order page using a sandbox-only endpoint.
pub async fn read_nex_open_orders(
    route: NexRoute,
    credentials: &ApiCredentials,
    query: &OpenOrdersQuery,
    timestamp: u64,
) -> Result<OpenOrdersPage> {
    let endpoint = sandbox_endpoint(route)?;
    crate::open_orders::read(&endpoint, credentials, query, timestamp).await
}

async fn check_endpoint(
    endpoint: &http::Endpoint,
    route: NexRoute,
    asset_id: Option<&str>,
) -> Result<NexCheck> {
    let instrument = asset_id.map(asset).transpose()?;
    let tls = http::tls()?;
    let health = get(endpoint, &tls, "/health", "/health", 16_384).await?;
    let book = match asset_id.zip(instrument) {
        Some((id, instrument)) => {
            let uri = format!("/book?token_id={id}");
            let reply = get(endpoint, &tls, "/book", &uri, 1_048_576).await?;
            Some(book_summary(&reply.body, instrument)?)
        }
        None => None,
    };
    Ok(NexCheck {
        origin: ORIGIN,
        route,
        health_status: health.status,
        book,
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::disallowed_macros,
    reason = "Unit test assertions and fixtures"
)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    const BOOK: &str = r#"{"asset_id":"1234","tick_size":"0.01","min_order_size":"5",
                         "bids":[{"price":"0.45","size":"20"}],"asks":[]}"#;

    #[test]
    fn checks_health_then_reads_requested_book_without_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut endpoint = http::Endpoint::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        // Exercise the split between the dial address and HTTP authority without network DNS.
        endpoint.host = "nex.invalid".into();
        endpoint.authority = "nex.invalid".into();
        endpoint.connect_ip = Some(Ipv4Addr::LOCALHOST.into());
        let server = std::thread::spawn(move || {
            for (path, body) in [("/health", "ok"), ("/book?token_id=1234", BOOK)] {
                let (mut stream, _) = listener.accept().unwrap();
                let lines: Vec<_> = BufReader::new(&stream)
                    .lines()
                    .map_while(std::io::Result::ok)
                    .take_while(|line| !line.is_empty())
                    .collect();
                assert_eq!(lines.first(), Some(&format!("GET {path} HTTP/1.1")));
                assert!(lines
                    .iter()
                    .any(|line| line.eq_ignore_ascii_case("host: nex.invalid")));
                assert!(!lines
                    .iter()
                    .any(|line| line.to_ascii_lowercase().starts_with("authorization:")));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let check = runtime
            .block_on(check_endpoint(&endpoint, NexRoute::Public, Some("1234")))
            .unwrap();
        server.join().unwrap();
        let book = check.book.unwrap();
        assert_eq!(check.health_status, 200);
        assert_eq!(book.tick_pips, 100);
        assert_eq!(book.minimum_size_micros, 5_000_000);
        assert_eq!((book.bid_levels, book.ask_levels), (1, 0));
    }

    #[test]
    fn preserves_sandbox_tls_name_and_rejects_cross_asset_books() {
        let public = sandbox_endpoint(NexRoute::Public).unwrap();
        let private = sandbox_endpoint(NexRoute::PrivateLink).unwrap();
        assert!(public.tls && private.tls);
        assert_eq!(public.host, private.host);
        assert_eq!(public.authority, private.authority);
        assert_eq!(public.connect_ip, Some(PUBLIC_IP.into()));
        assert_eq!(private.connect_ip, None);
        assert!(book_summary(BOOK.as_bytes(), asset("5678").unwrap()).is_err());
        assert!(asset("1234&market=9").is_err());
    }

    #[test]
    fn authenticated_read_hides_the_credential_owner_and_keeps_production_origin_separate() {
        const KEY: &str = "nex-fixture-owner";
        let auth = serde_json::json!({
            "api_key": KEY, "api_secret": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "passphrase": "nex-fixture-passphrase", "address": format!("0x{}", "12".repeat(20)),
        });
        let auth = serde_json::to_vec(&auth).unwrap();
        assert!(ClobClient::new(ORIGIN, ApiCredentials::from_json(&auth).unwrap()).is_err());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let endpoint = http::Endpoint::parse(&format!("http://{address}")).unwrap();
        let hash = [0xab; 32];
        let id = format!("0x{}", hex::encode(hash));
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let lines: Vec<_> = BufReader::new(&stream)
                .lines()
                .map_while(std::io::Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            assert_eq!(
                lines.first(),
                Some(&format!("GET /data/order/{id} HTTP/1.1"))
            );
            assert!(lines
                .iter()
                .any(|line| line.starts_with("poly_signature: ")));
            let body = serde_json::json!({"id":id,"status":"LIVE","asset_id":"1234",
                "side":"BUY","price":"0.44","original_size":"5","size_matched":"0",
                "expiration":"1800000120","owner":KEY,"maker_address":format!("0x{}", "12".repeat(20)),
                "order_type":"GTD"}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let reply = read_order_at(
            endpoint,
            ApiCredentials::from_json(&auth).unwrap(),
            hash,
            1_800_000_000,
        )
        .unwrap();
        peer.join().unwrap();
        assert_eq!(reply.status, 200);
        assert!(reply.error.is_none());
        assert!(!std::str::from_utf8(&reply.body).unwrap().contains(KEY));
    }
}
