//! Read-only receipt acquisition. TLS is verified against pinned Mozilla roots;
//! no redirects, pools, retries, proxy environment, or broadcast methods exist.
use crate::{
    receipts::{bytes, quantity, response, Receipt, BLOCK_LIMIT, RECEIPT_LIMIT},
    require, Error, ReceiptEvidence, ReceiptReading, Result,
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, Request, Uri};
use hyper_util::rt::TokioIo;
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio_rustls::{
    rustls::{pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};

struct Endpoint {
    host: String,
    port: u16,
    authority: String,
    path: String,
    tls: bool,
    identity: [u8; 32],
}
impl Endpoint {
    fn parse(value: &str) -> Result<Self> {
        require(value.len() <= 2048 && !value.contains('#'), "RPC URL")?;
        let uri: Uri = value.parse().map_err(|_| Error::Field("RPC URL"))?;
        let host = uri
            .host()
            .ok_or(Error::Field("RPC host"))?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        let authority = uri
            .authority()
            .ok_or(Error::Field("RPC authority"))?
            .as_str()
            .to_owned();
        require(!authority.contains('@'), "RPC URL userinfo")?;
        let tls = match uri.scheme_str() {
            Some("https") => true,
            Some("http") if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) => false,
            _ => return Err(Error::Field("RPC requires HTTPS or numeric loopback")),
        };
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        require(port != 0 && !host.is_empty(), "RPC port/host")?;
        let identity = pm_codec::sha256(
            format!("{}://{}:{}", if tls { "https" } else { "http" }, host, port).as_bytes(),
        );
        Ok(Self {
            host,
            port,
            authority,
            path: uri.path_and_query().map_or("/", |p| p.as_str()).to_owned(),
            tls,
            identity,
        })
    }
}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn http<S>(socket: S, endpoint: &Endpoint, body: Vec<u8>, bound: usize) -> Result<String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| Error::Transport("HTTP handshake"))?;
    let _driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let request = Request::builder()
        .method("POST")
        .uri(&endpoint.path)
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| Error::Transport("HTTP request"))?;
    let reply = sender
        .send_request(request)
        .await
        .map_err(|_| Error::Transport("HTTP exchange"))?;
    require(reply.status() == 200, "RPC HTTP status")?;
    let bytes = Limited::new(reply.into_body(), bound)
        .collect()
        .await
        .map_err(|_| Error::Transport("RPC body read/bound"))?
        .to_bytes();
    String::from_utf8(bytes.to_vec()).map_err(|_| Error::Field("RPC UTF-8"))
}
enum Call {
    Chain,
    Receipt([u8; 32]),
    Finalized,
    Canonical(u64),
}
impl Call {
    fn request(self) -> Result<(Vec<u8>, usize)> {
        let (id, method, params, bound) = match self {
            Self::Chain => (1, "eth_chainId", serde_json::json!([]), 4096),
            Self::Receipt(tx) => (
                2,
                "eth_getTransactionReceipt",
                serde_json::json!([format!("0x{}", hex::encode(tx))]),
                RECEIPT_LIMIT,
            ),
            Self::Finalized => (
                3,
                "eth_getBlockByNumber",
                serde_json::json!(["finalized", false]),
                BLOCK_LIMIT,
            ),
            Self::Canonical(height) => (
                4,
                "eth_getBlockByNumber",
                serde_json::json!([format!("0x{height:x}"), false]),
                BLOCK_LIMIT,
            ),
        };
        Ok((
            serde_json::to_vec(
                &serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .map_err(Error::Json)?,
            bound,
        ))
    }
}
async fn call(endpoint: &Endpoint, tls: &TlsConnector, request: Call) -> Result<String> {
    let (body, bound) = request.request()?;
    tokio::time::timeout(Duration::from_secs(3), async {
        let socket = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::TcpStream::connect((endpoint.host.as_str(), endpoint.port)),
        )
        .await
        .map_err(|_| Error::Transport("RPC connect deadline"))?
        .map_err(|_| Error::Transport("RPC connect"))?;
        if endpoint.tls {
            let name = ServerName::try_from(endpoint.host.clone())
                .map_err(|_| Error::Field("TLS server name"))?;
            let socket = tls
                .connect(name, socket)
                .await
                .map_err(|_| Error::Transport("TLS handshake"))?;
            http(socket, endpoint, body, bound).await
        } else {
            http(socket, endpoint, body, bound).await
        }
    })
    .await
    .map_err(|_| Error::Transport("RPC call deadline"))?
}
async fn read(endpoint: &Endpoint, tls: &TlsConnector, tx: [u8; 32]) -> Result<ReceiptReading> {
    let chain = call(endpoint, tls, Call::Chain).await?;
    require(
        quantity(&response::<String>(&chain, 1, 4096)?)? == 137,
        "chain id",
    )?;
    let receipt = call(endpoint, tls, Call::Receipt(tx)).await?;
    let parsed: Receipt = response(&receipt, 2, RECEIPT_LIMIT)?;
    require(
        bytes::<32>(&parsed.transaction_hash)? == tx,
        "receipt transaction",
    )?;
    let height = quantity(&parsed.block_number)?;
    // Finality is observed BEFORE canonical membership; an earlier canonical
    // reading followed by a reorg must not be blessed by a newer finalized head.
    let finalized = call(endpoint, tls, Call::Finalized).await?;
    let canonical = call(endpoint, tls, Call::Canonical(height)).await?;
    Ok(ReceiptReading {
        provider: endpoint.identity,
        chain,
        receipt,
        finalized,
        canonical,
    })
}

/// Acquisition retains raw responses; verify_receipt must succeed before the
/// engine can produce a money fact. No caller-supplied RPC method is accepted.
pub fn fetch_receipt(providers: &[String; 2], tx: [u8; 32]) -> Result<ReceiptEvidence> {
    require(tx != [0; 32], "zero transaction")?;
    let [a, b] = providers;
    let (a, b) = (Endpoint::parse(a)?, Endpoint::parse(b)?);
    require(
        a.tls == b.tls && a.identity != b.identity && ((!a.tls && !b.tls) || a.host != b.host),
        "distinct RPC origins",
    )?;
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| Error::Transport("TLS configuration"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tls = TlsConnector::from(Arc::new(config));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("RPC runtime"))?;
    let outcome = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(8), async {
            let first = read(&a, &tls, tx).await?;
            let second = read(&b, &tls, tx).await?;
            Ok(ReceiptEvidence {
                transaction: tx,
                readings: [first, second],
            })
        })
        .await
    });
    // Tokio DNS may use blocking resolver work. The caller's deadline must not
    // wait for a canceled resolver while dropping this short-lived runtime.
    runtime.shutdown_background();
    outcome.map_err(|_| Error::Transport("RPC receipt round deadline"))?
}
