//! Bounded direct HTTP connections shared by the receipt and authenticated readers.
//! No redirects, proxy environment, pools or automatic retries. See ENGINE_SLICE.
use crate::{require, Error, Result};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, Request, Uri};
use hyper_util::rt::TokioIo;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio_rustls::{
    rustls::{pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};

pub(crate) struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}
#[derive(Clone)]
pub(crate) struct Endpoint {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) authority: String,
    pub(crate) path: String,
    pub(crate) tls: bool,
    pub(crate) identity: [u8; 32],
    pub(crate) connect_ip: Option<IpAddr>,
}
impl Endpoint {
    pub(crate) fn parse(value: &str) -> Result<Self> {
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
            connect_ip: None,
        })
    }

    async fn connect(&self) -> std::io::Result<tokio::net::TcpStream> {
        match self.connect_ip {
            Some(ip) => tokio::net::TcpStream::connect(SocketAddr::new(ip, self.port)).await,
            None => tokio::net::TcpStream::connect((self.host.as_str(), self.port)).await,
        }
    }
}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn http<S>(
    socket: S,
    request: Request<Full<Bytes>>,
    bound: usize,
    clock: Option<&crate::TimeLease>,
) -> Result<Reply>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| Error::Transport("HTTP handshake"))?;
    let _driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    // The lease is checked at dispatch, after connection work, not just when
    // the caller prepared the request. A dropped permit never grants a retry.
    if let Some(clock) = clock {
        clock.bounds()?;
    }
    let reply = sender
        .send_request(request)
        .await
        .map_err(|_| Error::Transport("HTTP exchange"))?;
    let status = reply.status().as_u16();
    let bytes = Limited::new(reply.into_body(), bound)
        .collect()
        .await
        .map_err(|_| Error::Transport("RPC body read/bound"))?
        .to_bytes();
    Ok(Reply {
        status,
        body: bytes.to_vec(),
    })
}
pub(crate) async fn request(
    endpoint: &Endpoint,
    tls: &TlsConnector,
    request: Request<Full<Bytes>>,
    bound: usize,
) -> Result<Reply> {
    request_with_clock(endpoint, tls, request, bound, None).await
}
pub(crate) async fn request_with_clock(
    endpoint: &Endpoint,
    tls: &TlsConnector,
    request: Request<Full<Bytes>>,
    bound: usize,
    clock: Option<&crate::TimeLease>,
) -> Result<Reply> {
    request_guarded(endpoint, tls, request, bound, clock, None).await
}
pub(crate) async fn request_guarded(
    endpoint: &Endpoint,
    tls: &TlsConnector,
    request: Request<Full<Bytes>>,
    bound: usize,
    clock: Option<&crate::TimeLease>,
    stop: Option<&pm_journal::StopFence>,
) -> Result<Reply> {
    if let Some(stop) = stop {
        stop.check()
            .map_err(|_| Error::Field("persistent stop fence"))?;
    }
    if let Some(clock) = clock {
        clock.bounds()?;
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        let socket = tokio::time::timeout(Duration::from_secs(2), endpoint.connect())
            .await
            .map_err(|_| Error::Transport("RPC connect deadline"))?
            .map_err(|_| Error::Transport("RPC connect"))?;
        // Guard ciphertext writes too: TLS can buffer after accepting plaintext.
        let socket = crate::clock_stream::ClockStream::guarded(socket, clock, stop);
        if endpoint.tls {
            let name = ServerName::try_from(endpoint.host.clone())
                .map_err(|_| Error::Field("TLS server name"))?;
            let socket = tls
                .connect(name, socket)
                .await
                .map_err(|_| Error::Transport("TLS handshake"))?;
            http(socket, request, bound, clock).await
        } else {
            http(socket, request, bound, clock).await
        }
    })
    .await
    .map_err(|_| Error::Transport("RPC call deadline"))?
}
pub(crate) fn tls() -> Result<TlsConnector> {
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
    Ok(TlsConnector::from(Arc::new(config)))
}
#[cfg(test)]
#[path = "time_dispatch_tests.rs"]
mod time_dispatch_tests;
