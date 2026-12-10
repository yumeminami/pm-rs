//! Bounded direct HTTP connections shared by the receipt and authenticated readers.
//! No redirects, proxy environment or automatic retries. See ENGINE_SLICE.
use crate::clock_stream::{ClockStream, DispatchGuard};
use crate::{require, Error, Result};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, Request, Uri};
use hyper_util::rt::TokioIo;
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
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
#[path = "http_send_gate.rs"]
mod send_gate;
use send_gate::HttpSendStream;

struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}
fn authorize_post(request: &Request<Full<Bytes>>) -> Result<()> {
    if request
        .extensions()
        .get::<crate::PostGate>()
        .is_some_and(|gate| !gate.allows())
    {
        return Err(Error::Field(crate::LOCAL_POST_WITHHELD));
    }
    Ok(())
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
    let slot = Arc::new(Mutex::new(
        request.extensions().get::<crate::PostGate>().cloned(),
    ));
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(HttpSendStream::new(socket, slot)))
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
    authorize_post(&request)?;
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
pub(crate) struct Persistent {
    endpoint: Endpoint,
    tls: TlsConnector,
    state: Mutex<ConnectionState>,
}

struct ConnectionState {
    session: Option<Session>,
    runtime: tokio::runtime::Runtime,
}

struct Session {
    post: Arc<Mutex<Option<crate::PostGate>>>,
    sender: hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    _driver: Driver,
    guard: Arc<Mutex<DispatchGuard>>,
}

impl Persistent {
    pub(crate) fn new(endpoint: Endpoint) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Transport("CLOB runtime"))?;
        Ok(Self {
            endpoint,
            tls: tls()?,
            state: Mutex::new(ConnectionState {
                session: None,
                runtime,
            }),
        })
    }

    pub(crate) fn request(
        &self,
        mut request: Request<Full<Bytes>>,
        bound: usize,
        clock: Option<&crate::TimeLease>,
        stop: Option<&pm_journal::StopFence>,
    ) -> Result<Reply> {
        if let Some(clock) = clock {
            clock.bounds()?;
        }
        if let Some(stop) = stop {
            stop.check()
                .map_err(|_| Error::Field("persistent stop fence"))?;
        }
        request.headers_mut().remove(hyper::header::CONNECTION);
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::Transport("CLOB session lock"))?;
        let ConnectionState { session, runtime } = &mut *state;
        let existing = session
            .take()
            .filter(|old| !old.sender.is_closed() && !old._driver.0.is_finished());
        let guard = DispatchGuard::new(clock, stop);
        let (reply, surviving) = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut channel = if let Some(mut channel) = existing {
                    // A failed readiness check cannot have transmitted this request.
                    // A gated POST records its first plaintext write in HttpSendStream.
                    if channel.sender.ready().await.is_ok() {
                        channel
                    } else {
                        self.connect(guard.clone()).await?
                    }
                } else {
                    self.connect(guard.clone()).await?
                };
                *channel
                    .guard
                    .lock()
                    .map_err(|_| Error::Transport("CLOB dispatch guard"))? = guard;
                if let Some(clock) = clock {
                    clock.bounds()?;
                }
                if let Some(stop) = stop {
                    stop.check()
                        .map_err(|_| Error::Field("persistent stop fence"))?;
                }
                *channel
                    .post
                    .lock()
                    .map_err(|_| Error::Transport("HTTP write authorization"))? =
                    request.extensions().get::<crate::PostGate>().cloned();
                authorize_post(&request)?;
                let raw = channel
                    .sender
                    .send_request(request)
                    .await
                    .map_err(|_| Error::Transport("CLOB reused HTTP exchange"))?;
                let status = raw.status().as_u16();
                let closing = raw
                    .headers()
                    .get(hyper::header::CONNECTION)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| {
                        value
                            .split(',')
                            .any(|part| part.trim().eq_ignore_ascii_case("close"))
                    });
                let body = Limited::new(raw.into_body(), bound)
                    .collect()
                    .await
                    .map_err(|_| Error::Transport("CLOB reused HTTP body"))?
                    .to_bytes()
                    .to_vec();
                Ok((Reply { status, body }, (!closing).then_some(channel)))
            })
            .await
            .map_err(|_| Error::Transport("CLOB reused HTTP deadline"))?
        })?;
        *session = surviving;
        Ok(reply)
    }

    async fn connect(&self, dispatch: DispatchGuard) -> Result<Session> {
        let socket = tokio::time::timeout(Duration::from_secs(2), self.endpoint.connect())
            .await
            .map_err(|_| Error::Transport("CLOB connect deadline"))?
            .map_err(|_| Error::Transport("CLOB connect"))?;
        let guard = Arc::new(Mutex::new(dispatch));
        let socket = ClockStream::shared(socket, guard.clone());
        if self.endpoint.tls {
            let name = ServerName::try_from(self.endpoint.host.clone())
                .map_err(|_| Error::Field("CLOB TLS name"))?;
            let socket = self
                .tls
                .connect(name, socket)
                .await
                .map_err(|_| Error::Transport("CLOB TLS handshake"))?;
            session(socket, guard).await
        } else {
            session(socket, guard).await
        }
    }
}

async fn session<S>(socket: S, guard: Arc<Mutex<DispatchGuard>>) -> Result<Session>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let post = Arc::new(Mutex::new(None));
    let socket = HttpSendStream::new(socket, post.clone());
    let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| Error::Transport("CLOB HTTP handshake"))?;
    let driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    Ok(Session {
        post,
        sender,
        _driver: driver,
        guard,
    })
}
#[cfg(test)]
#[path = "time_dispatch_tests.rs"]
mod time_dispatch_tests;
