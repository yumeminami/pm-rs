//! Bounded public reader; the service owner alone journals and folds its messages.
//! Mutex guards status and nonblocking reset admission, never network or disk I/O.
use crate::stream_proxy::Proxy;
use crate::{require, BookBinding, Error, Result, StreamEvent, FRAME_LIMIT};
use futures_util::{SinkExt, StreamExt};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::{
    net::IpAddr,
    sync::{
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};
use tokio_tungstenite::{
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};

const QUEUE: usize = 64;
const WAIT: Duration = Duration::from_millis(100);
const NETWORK: Duration = Duration::from_secs(3);
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamConfig {
    pub version: u8,
    pub endpoint: String,
    pub condition_id: String,
    #[serde(default)]
    pub proxy: Option<String>,
}
struct Endpoint {
    url: String,
    host: String,
    port: u16,
    tls: bool,
}
impl Endpoint {
    fn new(value: &str) -> Result<Self> {
        require(
            value.len() <= 512 && !value.contains('#'),
            "stream endpoint",
        )?;
        let uri: hyper::Uri = value.parse().map_err(|_| Error::Field("stream endpoint"))?;
        let host = uri
            .host()
            .ok_or(Error::Field("stream host"))?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        require(
            !uri.authority()
                .ok_or(Error::Field("stream authority"))?
                .as_str()
                .contains('@')
                && uri
                    .path_and_query()
                    .is_some_and(|p| p.as_str() == "/ws/market"),
            "stream endpoint path/userinfo",
        )?;
        let tls = match uri.scheme_str() {
            Some("wss") if host == "ws-subscriptions-clob.polymarket.com" => true,
            Some("ws") if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) => false,
            _ => return Err(Error::Field("stream endpoint allowlist")),
        };
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        require(port > 0 && (!tls || port == 443), "stream port")?;
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else if tls {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            url: format!("{}://{authority}/ws/market", if tls { "wss" } else { "ws" }),
            host,
            port,
            tls,
        })
    }
}
impl StreamConfig {
    pub fn binding(&self, instrument: InstrumentId) -> Result<BookBinding> {
        require(self.version == 1, "stream config version")?;
        let endpoint = Endpoint::new(&self.endpoint)?;
        self.proxy.as_deref().map(Proxy::parse).transpose()?;
        let condition = hex::decode(
            self.condition_id
                .strip_prefix("0x")
                .ok_or(Error::Field("stream condition"))?,
        )
        .map_err(|_| Error::Field("stream condition"))?
        .try_into()
        .map_err(|_| Error::Field("stream condition"))?;
        let binding = BookBinding {
            version: 1,
            provider: pm_codec::sha256(endpoint.url.as_bytes()),
            condition,
            instrument: instrument.bytes(),
        };
        binding.validate()?;
        Ok(binding)
    }
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct ConnectionStatus {
    pub generation: u64,
    pub online: bool,
    pub fault: Option<String>,
}
pub struct Delivery {
    pub event: StreamEvent,
    pub received: Instant,
}
enum Control {
    Reset(u64),
}
pub struct MarketStream {
    requests: Option<SyncSender<Control>>,
    events: Receiver<Delivery>,
    status: Arc<Mutex<ConnectionStatus>>,
    join: Option<JoinHandle<()>>,
}
trait Socket: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Socket for T {}
type Connection = WebSocketStream<Box<dyn Socket>>;
async fn connect(
    endpoint: &Endpoint,
    proxy: Option<&Proxy>,
    subscription: &str,
) -> std::result::Result<Connection, &'static str> {
    let socket: Box<dyn Socket> = if let Some(proxy) = proxy {
        let authority = if endpoint.host.contains(':') {
            format!("[{}]:{}", endpoint.host, endpoint.port)
        } else {
            format!("{}:{}", endpoint.host, endpoint.port)
        };
        Box::new(proxy.connect(&authority).await?)
    } else {
        let socket = tokio::net::TcpStream::connect((endpoint.host.as_str(), endpoint.port))
            .await
            .map_err(|_| "stream-connect")?;
        socket.set_nodelay(true).map_err(|_| "stream-socket")?;
        Box::new(socket)
    };
    let socket: Box<dyn Socket> = if endpoint.tls {
        let config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| "stream-tls-config")?
                .with_root_certificates(RootCertStore {
                    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
                })
                .with_no_client_auth();
        let tls = TlsConnector::from(Arc::new(config));
        let name = ServerName::try_from(endpoint.host.clone()).map_err(|_| "stream-tls-name")?;
        Box::new(tls.connect(name, socket).await.map_err(|_| "stream-tls")?)
    } else {
        socket
    };
    let config = WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(0)
        .max_write_buffer_size(FRAME_LIMIT.saturating_add(1024))
        .max_message_size(Some(FRAME_LIMIT))
        .max_frame_size(Some(FRAME_LIMIT));
    let (mut connection, _) =
        tokio_tungstenite::client_async_with_config(&endpoint.url, socket, Some(config))
            .await
            .map_err(|_| "stream-handshake")?;
    connection
        .send(Message::Text(subscription.to_owned().into()))
        .await
        .map_err(|_| "stream-subscribe")?;
    Ok(connection)
}
fn update(
    status: &Mutex<ConnectionStatus>,
    generation: u64,
    online: bool,
    fault: Option<&str>,
) -> bool {
    let Ok(mut status) = status.lock() else {
        return false;
    };
    *status = ConnectionStatus {
        generation,
        online,
        fault: fault.map(str::to_owned),
    };
    true
}
fn control(requests: &Receiver<Control>, generation: u64) -> std::result::Result<bool, ()> {
    match requests.try_recv() {
        Ok(Control::Reset(id)) => Ok(id == generation),
        Err(TryRecvError::Empty) => Ok(false),
        Err(TryRecvError::Disconnected) => Err(()),
    }
}
fn publish(
    events: &SyncSender<Delivery>,
    event: StreamEvent,
) -> std::result::Result<(), &'static str> {
    events
        .try_send(Delivery {
            event,
            received: Instant::now(),
        })
        .map_err(|_| "stream-backpressure")
}
async fn receive(
    connection: &mut Connection,
    generation: u64,
    events: &SyncSender<Delivery>,
    requests: &Receiver<Control>,
) -> std::result::Result<(), &'static str> {
    let mut sequence = 0u64;
    let mut ping = Instant::now();
    let mut pong = Instant::now();
    loop {
        match control(requests, generation) {
            Err(()) => return Ok(()),
            Ok(true) => return Err("stream-resnapshot"),
            _ => {}
        }
        if pong.elapsed() >= Duration::from_secs(20) {
            return Err("stream-pong-timeout");
        }
        if ping.elapsed() >= Duration::from_secs(10) {
            tokio::time::timeout(NETWORK, connection.send(Message::Text("PING".into())))
                .await
                .map_err(|_| "stream-write-timeout")?
                .map_err(|_| "stream-write")?;
            ping = Instant::now();
        }
        let message = match tokio::time::timeout(WAIT, connection.next()).await {
            Err(_) => continue,
            Ok(None) => return Err("stream-closed"),
            Ok(Some(Err(_))) => return Err("stream-read"),
            Ok(Some(Ok(message))) => message,
        };
        match message {
            Message::Text(text) if text.as_str() == "PONG" => {
                pong = Instant::now();
            }
            Message::Text(text) => {
                sequence = sequence.checked_add(1).ok_or("stream-sequence")?;
                let received_ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|t| u64::try_from(t.as_nanos()).ok())
                    .ok_or("stream-clock")?;
                publish(
                    events,
                    StreamEvent::Frame {
                        generation,
                        sequence,
                        received_ns,
                        text: text.to_string(),
                    },
                )?;
            }
            Message::Ping(_) => {
                tokio::time::timeout(NETWORK, connection.flush())
                    .await
                    .map_err(|_| "stream-write-timeout")?
                    .map_err(|_| "stream-write")?;
            }
            Message::Pong(_) => {}
            Message::Close(_) => return Err("stream-closed"),
            _ => return Err("stream-binary-message"),
        }
    }
}
async fn run(
    endpoint: Endpoint,
    proxy: Option<Proxy>,
    subscription: String,
    events: SyncSender<Delivery>,
    requests: Receiver<Control>,
    status: Arc<Mutex<ConnectionStatus>>,
) {
    let mut generation = 0u64;
    let mut backoff_ms = 100u64;
    loop {
        if control(&requests, generation).is_err() {
            break;
        }
        let Some(next) = generation.checked_add(1) else {
            break;
        };
        generation = next;
        if !update(&status, generation, false, Some("stream-connecting")) {
            break;
        }
        let result =
            match tokio::time::timeout(NETWORK, connect(&endpoint, proxy.as_ref(), &subscription))
                .await
            {
                Err(_) => Err("stream-connect-timeout"),
                Ok(Err(code)) => Err(code),
                Ok(Ok(mut connection)) => {
                    if !update(&status, generation, true, None) {
                        break;
                    }
                    match publish(&events, StreamEvent::Connected { generation }) {
                        Err(code) => Err(code),
                        Ok(()) => {
                            let connected = Instant::now();
                            let result =
                                receive(&mut connection, generation, &events, &requests).await;
                            if connected.elapsed() >= Duration::from_secs(30) {
                                backoff_ms = 100;
                            }
                            result
                        }
                    }
                }
            };
        let Err(reason) = result else {
            break;
        };
        if !update(&status, generation, false, Some(reason)) {
            break;
        }
        let mut gap = Delivery {
            event: StreamEvent::Gap {
                generation,
                reason: reason.into(),
            },
            received: Instant::now(),
        };
        loop {
            if control(&requests, generation).is_err() {
                return;
            }
            match events.try_send(gap) {
                Ok(()) => break,
                Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(value)) => gap = value,
            }
            tokio::time::sleep(WAIT).await;
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(backoff_ms) {
            if control(&requests, generation).is_err() {
                return;
            }
            tokio::time::sleep(WAIT).await;
        }
        backoff_ms = backoff_ms.saturating_mul(2).min(10_000);
    }
    let _ = update(&status, generation, false, Some("stream-stopped"));
}
impl MarketStream {
    pub fn start(config: &StreamConfig, instrument: InstrumentId) -> Result<Self> {
        config.binding(instrument)?;
        let endpoint = Endpoint::new(&config.endpoint)?;
        let proxy = config.proxy.as_deref().map(Proxy::parse).transpose()?;
        let mut buffer = [0; 78];
        let asset = instrument
            .write_decimal(&mut buffer)
            .map_err(|_| Error::Field("stream instrument"))?;
        let subscription = serde_json::json!({"type":"market","assets_ids":[asset]}).to_string();
        let (events, receiver) = mpsc::sync_channel(QUEUE);
        let (requests, control) = mpsc::sync_channel(1);
        let status = Arc::new(Mutex::new(ConnectionStatus::default()));
        let worker_status = Arc::clone(&status);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .map_err(|_| Error::Transport("stream runtime"))?;
        let join = std::thread::Builder::new()
            .name("pm-market".into())
            .spawn(move || {
                runtime.block_on(run(
                    endpoint,
                    proxy,
                    subscription,
                    events,
                    control,
                    worker_status,
                ));
                runtime.shutdown_background();
            })
            .map_err(|_| Error::Transport("stream worker"))?;
        Ok(Self {
            requests: Some(requests),
            events: receiver,
            status,
            join: Some(join),
        })
    }
    pub fn status(&self) -> Result<ConnectionStatus> {
        self.status
            .lock()
            .map(|s| s.clone())
            .map_err(|_| Error::Transport("stream status"))
    }
    pub fn take(&self) -> Result<Option<Delivery>> {
        match self.events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Error::Transport("stream worker stopped")),
        }
    }
    pub fn resnapshot(&self, generation: u64) -> Result<()> {
        // Bind nonblocking admission to the status transition. The reader marks
        // offline, then drains old requests before publishing another generation.
        let status = self
            .status
            .lock()
            .map_err(|_| Error::Transport("stream status"))?;
        if !status.online || status.generation != generation {
            return Ok(());
        }
        match self
            .requests
            .as_ref()
            .ok_or(Error::Transport("stream stopped"))?
            .try_send(Control::Reset(generation))
        {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(Error::Transport("stream worker stopped")),
        }
    }
}
impl Drop for MarketStream {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn stale_resets_cannot_occupy_the_current_connections_control_slot() {
        let (sender, commands) = mpsc::sync_channel(1);
        let (_producer, events) = mpsc::sync_channel(1);
        let reader = MarketStream {
            requests: Some(sender),
            events,
            status: Arc::new(Mutex::new(ConnectionStatus {
                generation: 2,
                online: true,
                fault: None,
            })),
            join: None,
        };
        reader.resnapshot(1).unwrap();
        assert!(matches!(commands.try_recv(), Err(TryRecvError::Empty)));
        reader.resnapshot(2).unwrap();
        reader.resnapshot(2).unwrap();
        assert!(matches!(commands.try_recv(), Ok(Control::Reset(2))));
        reader.status.lock().unwrap().online = false;
        reader.resnapshot(2).unwrap();
        assert!(matches!(commands.try_recv(), Err(TryRecvError::Empty)));
    }
}
