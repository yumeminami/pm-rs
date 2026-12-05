//! Fixed public origin, verified TLS and bounded requests; no credentials.
use crate::{require, Error, Result};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, Request, Uri};
use hyper_util::rt::TokioIo;
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};

pub(crate) struct Endpoint {
    pub origin: String,
    host: String,
    authority: String,
    port: u16,
    pub(crate) tls: bool,
    prefer_ipv4: bool,
}
impl Endpoint {
    pub fn parse(origin: &str) -> Result<Self> {
        Self::parse_for(origin, "gamma-api.polymarket.com")
    }
    pub fn parse_data(origin: &str) -> Result<Self> {
        Self::parse_for(origin, "data-api.polymarket.com")
    }
    pub fn binance() -> Result<Self> {
        Self::parse_for("https://api.binance.com", "api.binance.com")
    }
    pub(crate) fn binance_origin(origin: &str) -> Result<Self> {
        let allowed = if origin == "https://data-api.binance.vision" {
            "data-api.binance.vision"
        } else {
            "api.binance.com"
        };
        Self::parse_for(origin, allowed)
    }
    pub fn clob() -> Result<Self> {
        Self::parse_for("https://clob.polymarket.com", "clob.polymarket.com")
    }
    pub(crate) fn okx() -> Result<Self> {
        let mut endpoint = Self::parse_for("https://www.okx.com", "www.okx.com")?;
        endpoint.prefer_ipv4 = true;
        Ok(endpoint)
    }
    pub(crate) fn hyperliquid() -> Result<Self> {
        Self::parse_for("https://api.hyperliquid.xyz", "api.hyperliquid.xyz")
    }
    pub(crate) fn parse_for(origin: &str, allowed: &str) -> Result<Self> {
        require(
            origin.len() <= 512 && !origin.contains('#'),
            "metadata origin",
        )?;
        let uri: Uri = origin
            .parse()
            .map_err(|_| Error::Field("metadata origin"))?;
        let host = uri
            .host()
            .ok_or(Error::Field("metadata host"))?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        let authority = uri
            .authority()
            .ok_or(Error::Field("metadata authority"))?
            .as_str();
        require(
            !authority.contains('@') && uri.path_and_query().is_none_or(|p| p.as_str() == "/"),
            "metadata origin path/userinfo",
        )?;
        let tls = match uri.scheme_str() {
            Some("https") if host == allowed => true,
            Some("http") if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) => false,
            _ => return Err(Error::Field("metadata origin allowlist")),
        };
        require(
            uri.port_u16().is_some() || uri.authority().is_some_and(|a| a.as_str() == a.host()),
            "metadata port",
        )?;
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        require(port > 0 && (!tls || port == 443), "metadata port")?;
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else if tls {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            origin: format!("{}://{authority}", if tls { "https" } else { "http" }),
            host,
            authority,
            port,
            tls,
            prefer_ipv4: false,
        })
    }
}
pub(crate) struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub date_ms: Option<u64>,
}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn http<S>(socket: S, request: Request<Full<Bytes>>, bound: usize) -> Result<Reply>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| Error::Transport("HTTP handshake"))?;
    let _driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let reply = sender
        .send_request(request)
        .await
        .map_err(|_| Error::Transport("HTTP exchange"))?;
    let status = reply.status().as_u16();
    let date_ms = reply.headers().get("Date").and_then(http_date_ms);
    let body = Limited::new(reply.into_body(), bound)
        .collect()
        .await
        .map_err(|_| Error::Transport("body bound/read"))?
        .to_bytes()
        .to_vec();
    Ok(Reply {
        status,
        body,
        date_ms,
    })
}
fn http_date_ms(value: &hyper::header::HeaderValue) -> Option<u64> {
    let value = value.to_str().ok()?.strip_suffix(" GMT")?;
    let time = time::OffsetDateTime::parse(
        &format!("{value} +0000"),
        &time::format_description::well_known::Rfc2822,
    )
    .ok()?;
    u64::try_from(time.unix_timestamp()).ok()?.checked_mul(1000)
}

#[cfg(test)]
#[test]
fn parses_the_http_date_utc_second() {
    use hyper::header::HeaderValue;
    assert_eq!(
        http_date_ms(&HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT")),
        Some(1_445_412_480_000)
    );
    assert_eq!(http_date_ms(&HeaderValue::from_static("invalid")), None);
}

pub(crate) fn fetch(endpoint: &Endpoint, id: &str) -> Result<Reply> {
    fetch_path(endpoint, &format!("/markets/{id}"))
}
pub(crate) fn fetch_path(endpoint: &Endpoint, path: &str) -> Result<Reply> {
    fetch_path_proxy(endpoint, path, None)
}
async fn secure_http<S>(
    socket: S,
    tls: &TlsConnector,
    endpoint: &Endpoint,
    request: Request<Full<Bytes>>,
    bound: usize,
) -> Result<Reply>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let name = ServerName::try_from(endpoint.host.clone())
        .map_err(|_| Error::Field("metadata server name"))?;
    let stream = tls
        .connect(name, socket)
        .await
        .map_err(|_| Error::Transport("TLS handshake"))?;
    http(stream, request, bound).await
}
pub(crate) fn fetch_path_proxy(
    endpoint: &Endpoint,
    path: &str,
    proxy: Option<&crate::stream_proxy::Proxy>,
) -> Result<Reply> {
    request_path(endpoint, path, proxy, crate::BODY_LIMIT, None)
}

pub(crate) fn fetch_path_bounded(
    endpoint: &Endpoint,
    path: &str,
    proxy: Option<&crate::stream_proxy::Proxy>,
    bound: usize,
) -> Result<Reply> {
    request_path(endpoint, path, proxy, bound, None)
}

// Hyperliquid's public info endpoint uses POST for read-only data requests.
pub(crate) fn public_info(endpoint: &Endpoint, body: Vec<u8>, bound: usize) -> Result<Reply> {
    request_path(endpoint, "/info", None, bound, Some(body))
}

fn request_path(
    endpoint: &Endpoint,
    path: &str,
    proxy: Option<&crate::stream_proxy::Proxy>,
    bound: usize,
    body: Option<Vec<u8>>,
) -> Result<Reply> {
    require(
        proxy.is_none() || endpoint.tls,
        "metadata proxy requires TLS",
    )?;
    let mut builder = Request::builder();
    if body.is_some() {
        builder = builder.header("Content-Type", "application/json");
    }
    let request = builder
        .method(if body.is_some() { "POST" } else { "GET" })
        .uri(path)
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .header("Cache-Control", "no-cache, no-store")
        .header("Pragma", "no-cache")
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(|_| Error::Field("metadata request"))?;
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| Error::Transport("TLS configuration"))?
            .with_root_certificates(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            })
            .with_no_client_auth();
    let tls = TlsConnector::from(Arc::new(config));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("metadata runtime"))?;
    let result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), async {
            if let Some(proxy) = proxy {
                let socket = tokio::time::timeout(
                    Duration::from_secs(2),
                    proxy.connect(&format!("{}:{}", endpoint.host, endpoint.port)),
                )
                .await
                .map_err(|_| Error::Transport("metadata proxy deadline"))?
                .map_err(Error::Transport)?;
                return secure_http(socket, &tls, endpoint, request, bound).await;
            }
            let socket = tokio::time::timeout(Duration::from_secs(2), connect(endpoint))
                .await
                .map_err(|_| Error::Transport("metadata connect deadline"))?
                .map_err(|_| Error::Transport("metadata connect"))?;
            if endpoint.tls {
                secure_http(socket, &tls, endpoint, request, bound).await
            } else {
                http(socket, request, bound).await
            }
        })
        .await
    });
    runtime.shutdown_background();
    result.map_err(|_| Error::Transport("metadata call deadline"))?
}

async fn connect(endpoint: &Endpoint) -> std::io::Result<tokio::net::TcpStream> {
    let target = (endpoint.host.as_str(), endpoint.port);
    if !endpoint.prefer_ipv4 {
        return tokio::net::TcpStream::connect(target).await;
    }
    let mut addresses: Vec<_> = tokio::net::lookup_host(target).await?.collect();
    // A slow first CDN address must not consume the entire connect deadline.
    addresses.sort_by_key(std::net::SocketAddr::is_ipv6);
    let mut candidates = tokio::task::JoinSet::new();
    for address in addresses.into_iter().take(8) {
        candidates.spawn(tokio::net::TcpStream::connect(address));
    }
    while let Some(connected) = candidates.join_next().await {
        if let Ok(Ok(socket)) = connected {
            return Ok(socket);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotConnected,
        "outcome feed address unavailable",
    ))
}
