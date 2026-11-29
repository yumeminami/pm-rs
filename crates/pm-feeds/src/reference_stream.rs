//! Bounded authenticated reader. Only sanitized facts cross into the owner queue.
//! Status becomes offline before retry or parking; queued facts do not prove liveness.
mod config;
use crate::reference_source::Endpoint;
use crate::ReferenceConfig;
use crate::{
    stream_proxy::Proxy,
    ws::{Connection, DialError},
};
use crate::{
    Error, ReferenceFact, ReferenceFault, ReferenceParser, ReferenceSymbol, Result, PING_RID,
    REFERENCE_FRAME_LIMIT,
};
pub use config::ReferenceCredentials;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    sync::{
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_tungstenite::tungstenite::Message;
const NETWORK: Duration = Duration::from_secs(3);
const WAIT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Default, Serialize)]
pub struct ReferenceStatus {
    pub generation: u64,
    pub online: bool,
    pub terminal: bool,
    pub fault: Option<&'static str>,
}
pub struct ReferenceDelivery {
    pub generation: u64,
    pub sequence: u64,
    pub received_ns: u64,
    pub fact: ReferenceFact,
    pub received: Instant,
}
pub struct ReferenceStream {
    requests: Option<SyncSender<u64>>,
    events: Receiver<ReferenceDelivery>,
    status: Arc<Mutex<ReferenceStatus>>,
    join: Option<JoinHandle<()>>,
}
struct Failure {
    code: &'static str,
    fatal: bool,
    minimum_ms: u64,
    draining: bool,
}
impl Failure {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            fatal: false,
            minimum_ms: 0,
            draining: false,
        }
    }
    fn protocol(f: ReferenceFault) -> Self {
        let code = match f {
            ReferenceFault::Authentication => "reference-authentication",
            ReferenceFault::AuthUnavailable => "reference-auth-unavailable",
            ReferenceFault::Provider => "reference-provider",
            ReferenceFault::Sequence => "reference-sequence",
            ReferenceFault::Dropped => "reference-dropped",
            ReferenceFault::Snapshot => "reference-snapshot",
            ReferenceFault::Precision => "reference-precision",
            ReferenceFault::Causality => "reference-causality",
            ReferenceFault::Subscription => "reference-subscription",
            ReferenceFault::PeerPolicy => "reference-peer-policy",
            ReferenceFault::Bound => "reference-bound",
            ReferenceFault::Schema => "reference-schema",
        };
        Self {
            fatal: matches!(
                f,
                ReferenceFault::Authentication
                    | ReferenceFault::Provider
                    | ReferenceFault::PeerPolicy
                    | ReferenceFault::Subscription
            ),
            ..Self::new(code)
        }
    }
    fn dial(e: DialError) -> Self {
        Self {
            fatal: e.fatal,
            minimum_ms: e.retry_after_ms.unwrap_or(0),
            ..Self::new(e.code)
        }
    }
}
fn control(requests: &Receiver<u64>, generation: u64) -> std::result::Result<bool, ()> {
    match requests.try_recv() {
        Ok(id) => Ok(id == generation),
        Err(TryRecvError::Empty) => Ok(false),
        Err(TryRecvError::Disconnected) => Err(()),
    }
}
fn update(
    status: &Mutex<ReferenceStatus>,
    generation: u64,
    online: bool,
    failure: Option<&Failure>,
) -> std::result::Result<(), Failure> {
    *status
        .lock()
        .map_err(|_| Failure::new("reference-status"))? = ReferenceStatus {
        generation,
        online,
        terminal: failure.is_some_and(|f| f.fatal),
        fault: failure.map(|f| f.code),
    };
    Ok(())
}
async fn send(connection: &mut Connection, text: String) -> std::result::Result<(), Failure> {
    tokio::time::timeout(NETWORK, connection.send(Message::Text(text.into())))
        .await
        .map_err(|_| Failure::new("reference-write-timeout"))?
        .map_err(|_| Failure::new("reference-write"))
}
async fn receive(
    connection: &mut Connection,
    generation: u64,
    symbols: &[ReferenceSymbol],
    events: &SyncSender<ReferenceDelivery>,
    requests: &Receiver<u64>,
    status: &Mutex<ReferenceStatus>,
) -> std::result::Result<(), Failure> {
    let mut parser = ReferenceParser::new(symbols).map_err(Failure::protocol)?;
    let mut deadline = Instant::now();
    let mut ping = Instant::now();
    let mut pending_pong: Option<Instant> = None;
    let mut sequence = 0u64;
    loop {
        match control(requests, generation) {
            Err(()) => return Ok(()),
            Ok(true) => return Err(Failure::new("reference-resnapshot")),
            _ => {}
        }
        if !parser.ready() && deadline.elapsed() >= NETWORK {
            return Err(Failure::new("reference-snapshot-timeout"));
        }
        if pending_pong.is_some_and(|at| at.elapsed() >= Duration::from_secs(30)) {
            return Err(Failure::new("reference-pong-timeout"));
        }
        if pending_pong.is_none() && ping.elapsed() >= Duration::from_secs(10) {
            send(
                connection,
                serde_json::json!({"op":"ping","rid":PING_RID}).to_string(),
            )
            .await?;
            pending_pong = Some(Instant::now());
            ping = Instant::now();
        }
        let message = match tokio::time::timeout(WAIT, connection.next()).await {
            Err(_) => continue,
            Ok(None) => return Err(Failure::new("reference-closed")),
            Ok(Some(Err(_))) => return Err(Failure::new("reference-read")),
            Ok(Some(Ok(m))) => m,
        };
        match message {
            Message::Text(text) => {
                let received = Instant::now();
                let received_ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|d| u64::try_from(d.as_nanos()).ok())
                    .ok_or_else(|| Failure::new("reference-clock"))?;
                let Some(fact) = parser
                    .accept(&text, received_ns / 1_000_000)
                    .map_err(Failure::protocol)?
                else {
                    pending_pong = None;
                    continue;
                };
                if matches!(fact, ReferenceFact::Authenticated) {
                    for text in parser.subscriptions().map_err(Failure::protocol)? {
                        send(connection, text).await?;
                    }
                    deadline = Instant::now();
                    update(status, generation, true, None)?;
                }
                sequence = sequence
                    .checked_add(1)
                    .ok_or_else(|| Failure::new("reference-sequence"))?;
                events
                    .try_send(ReferenceDelivery {
                        generation,
                        sequence,
                        received_ns,
                        fact,
                        received,
                    })
                    .map_err(|_| Failure::new("reference-backpressure"))?;
            }
            Message::Ping(_) => {
                tokio::time::timeout(NETWORK, connection.flush())
                    .await
                    .map_err(|_| Failure::new("reference-write-timeout"))?
                    .map_err(|_| Failure::new("reference-write"))?;
            }
            Message::Pong(_) => {}
            Message::Close(frame) => {
                let code = frame.map(|f| u16::from(f.code));
                return Err(Failure {
                    fatal: matches!(code, Some(1008 | 4001 | 4008)),
                    draining: code == Some(4003),
                    ..Failure::new("reference-closed")
                });
            }
            _ => return Err(Failure::new("reference-binary")),
        }
    }
}
async fn run(
    endpoint: Endpoint,
    proxy: Option<Proxy>,
    symbols: Vec<ReferenceSymbol>,
    credentials: ReferenceCredentials,
    events: SyncSender<ReferenceDelivery>,
    requests: Receiver<u64>,
    status: Arc<Mutex<ReferenceStatus>>,
) {
    let mut generation = 0u64;
    let mut backoff = 1000u64;
    let randomness = RandomState::new();
    loop {
        if control(&requests, generation).is_err() {
            break;
        }
        let Some(next) = generation.checked_add(1) else {
            break;
        };
        generation = next;
        if update(
            &status,
            generation,
            false,
            Some(&Failure::new("reference-connecting")),
        )
        .is_err()
        {
            break;
        }
        let result = async {
            let mut connection = tokio::time::timeout(
                NETWORK,
                crate::ws::dial(
                    &endpoint.url,
                    &endpoint.host,
                    endpoint.port,
                    endpoint.tls,
                    proxy.as_ref(),
                    REFERENCE_FRAME_LIMIT,
                ),
            )
            .await
            .map_err(|_| Failure::new("reference-connect-timeout"))?
            .map_err(Failure::dial)?;
            let auth = credentials.auth().map_err(|_| Failure {
                fatal: true,
                ..Failure::new("reference-auth-encoding")
            })?;
            send(&mut connection, auth.to_string()).await?;
            let connected = Instant::now();
            let result = receive(
                &mut connection,
                generation,
                &symbols,
                &events,
                &requests,
                &status,
            )
            .await;
            if connected.elapsed() >= Duration::from_secs(30) {
                backoff = 1000;
            }
            result
        }
        .await;
        let Err(failure) = result else {
            break;
        };
        if update(&status, generation, false, Some(&failure)).is_err() {
            break;
        }
        let mut hash = randomness.build_hasher();
        hash.write_u64(generation);
        hash.write_u64(backoff);
        let cap = if failure.draining { 10_000 } else { backoff };
        let delay = failure.minimum_ms.saturating_add(
            hash.finish()
                .checked_rem(cap.saturating_add(1))
                .unwrap_or(0),
        );
        let started = Instant::now();
        while failure.fatal || started.elapsed() < Duration::from_millis(delay) {
            if control(&requests, generation).is_err() {
                return;
            }
            tokio::time::sleep(WAIT).await;
        }
        backoff = backoff.saturating_mul(2).min(30_000);
    }
    let _ = update(
        &status,
        generation,
        false,
        Some(&Failure::new("reference-stopped")),
    );
}
impl ReferenceStream {
    pub fn request_stop(&mut self) {
        self.requests.take();
    }
    /// Join before draining; the queue stays bounded at its transport capacity.
    pub fn finish(&mut self) -> Result<Vec<ReferenceDelivery>> {
        self.request_stop();
        if let Some(join) = self.join.take() {
            join.join()
                .map_err(|_| Error::Transport("reference worker panicked"))?;
        }
        Ok(self.events.try_iter().collect())
    }
    pub fn start(config: &ReferenceConfig, credentials: ReferenceCredentials) -> Result<Self> {
        config.binding()?;
        let endpoint = Endpoint::new(&config.endpoint)?;
        let proxy = config.proxy.as_deref().map(Proxy::parse).transpose()?;
        let symbols = config.symbols.clone();
        let (events, receiver) = mpsc::sync_channel(64);
        let (requests, control) = mpsc::sync_channel(1);
        let status = Arc::new(Mutex::new(ReferenceStatus::default()));
        let worker = Arc::clone(&status);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .map_err(|_| Error::Transport("reference runtime"))?;
        let join = std::thread::Builder::new()
            .name("pm-reference".into())
            .spawn(move || {
                runtime.block_on(run(
                    endpoint,
                    proxy,
                    symbols,
                    credentials,
                    events,
                    control,
                    worker,
                ));
                runtime.shutdown_background();
            })
            .map_err(|_| Error::Transport("reference worker"))?;
        Ok(Self {
            requests: Some(requests),
            events: receiver,
            status,
            join: Some(join),
        })
    }
    pub fn status(&self) -> Result<ReferenceStatus> {
        self.status
            .lock()
            .map(|s| s.clone())
            .map_err(|_| Error::Transport("reference status"))
    }
    pub fn take(&self) -> Result<Option<ReferenceDelivery>> {
        match self.events.try_recv() {
            Ok(d) => Ok(Some(d)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Error::Transport("reference worker stopped")),
        }
    }
    pub fn resnapshot(&self, generation: u64) -> Result<()> {
        let status = self
            .status
            .lock()
            .map_err(|_| Error::Transport("reference status"))?;
        if !status.online || status.generation != generation {
            return Ok(());
        }
        match self
            .requests
            .as_ref()
            .ok_or(Error::Transport("reference stopped"))?
            .try_send(generation)
        {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(Error::Transport("reference worker stopped")),
        }
    }
}
impl Drop for ReferenceStream {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects
    )]
    use super::*;
    use crate::AUTH_RID;
    use serde_json::json;
    fn config(endpoint: String) -> ReferenceConfig {
        ReferenceConfig {
            version: 1,
            endpoint,
            symbols: vec![ReferenceSymbol::Btc],
            proxy: None,
        }
    }
    #[test]
    fn reference_origins_credentials_and_stale_reset_admission_are_bounded() {
        for bad in [
            "ws://example.com/ws",
            "wss://ws-live-v2.polymarket.com:444/ws",
            "wss://ws-live-v2.polymarket.com/ws?key=x",
            "wss://user@ws-live-v2.polymarket.com/ws",
            "wss://ws-live-v2.polymarket.com/ws#x",
            "wss://ws-live-v2.polymarket.com/ws/",
        ] {
            assert!(config(bad.into()).binding().is_err());
        }
        assert!(config("wss://ws-live-v2.polymarket.com/ws".into())
            .binding()
            .is_ok());
        for bad in [b"{}".as_slice(),br#"{"api_key":"secret-canary","secret":true,"passphrase":"p","chainlink_api_key":"c"}"#] {
            let error=ReferenceCredentials::from_json(bad).err().unwrap();assert!(!format!("{error}").contains("secret-canary"));
        }
        let (requests, commands) = mpsc::sync_channel(1);
        let (_producer, events) = mpsc::sync_channel(1);
        let reader = ReferenceStream {
            requests: Some(requests),
            events,
            status: Arc::new(Mutex::new(ReferenceStatus {
                generation: 2,
                online: true,
                terminal: false,
                fault: None,
            })),
            join: None,
        };
        reader.resnapshot(1).unwrap();
        assert!(matches!(commands.try_recv(), Err(TryRecvError::Empty)));
        reader.resnapshot(2).unwrap();
        reader.resnapshot(2).unwrap();
        assert_eq!(commands.try_recv().unwrap(), 2);
        reader.status.lock().unwrap().online = false;
        reader.resnapshot(2).unwrap();
        assert!(matches!(commands.try_recv(), Err(TryRecvError::Empty)));
    }
    #[test]
    fn undrained_authenticated_queue_is_bounded_and_fenced_before_reconnect() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config=config(format!("ws://{}/ws",listener.local_addr().unwrap()));
            let credentials=ReferenceCredentials::from_json(br#"{"api_key":"a","secret":"s","passphrase":"p","chainlink_api_key":"c"}"#).unwrap();
            let reader=ReferenceStream::start(&config,credentials).unwrap();
            tokio::time::timeout(Duration::from_secs(8),async {
                let (socket,_)=listener.accept().await.unwrap();
                let mut peer=tokio_tungstenite::accept_async(socket).await.unwrap();
                let auth=peer.next().await.unwrap().unwrap();
                assert_eq!(serde_json::from_str::<serde_json::Value>(auth.to_text().unwrap()).unwrap()["op"],"auth");
                peer.send(Message::Text(json!({"op":"authed","rid":AUTH_RID}).to_string().into())).await.unwrap();
                for _ in 0..2 {
                    let sub=peer.next().await.unwrap().unwrap();let v:serde_json::Value=serde_json::from_str(sub.to_text().unwrap()).unwrap();
                    let channel=v["subscriptions"][0]["channel"].as_str().unwrap();
                    peer.send(Message::Text(json!({"op":"subscribed","rid":v["rid"],"channel":channel,"provider":"chainlink"}).to_string().into())).await.unwrap();
                    let mut payload=json!({"symbol":"btcusd","source":"chainlink","data":[]});
                    if channel.ends_with("twap") {payload["window_seconds"]=60.into();}
                    peer.send(Message::Text(json!({"v":1,"channel":channel,"seq":1,"ts":1000,"snapshot":true,"payload":payload}).to_string().into())).await.unwrap();
                }
                for seq in 2..200 {
                    let value=json!({"v":1,"channel":"price.crypto","seq":seq,"ts":1000,"payload":{"symbol":"btcusd","source":"chainlink","timestamp":1000,"value":123,"full_accuracy_value":"123"}});
                    if peer.send(Message::Text(value.to_string().into())).await.is_err() {break;}
                }
                loop {
                    let status=reader.status().unwrap();
                    if !status.online && (status.generation>1 || status.fault==Some("reference-backpressure")) {break;}
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let mut count=0;
                while let Some(d)=reader.take().unwrap() {count+=1;assert_eq!(d.sequence,count);assert_eq!(d.generation,1);}
                assert_eq!(count,64);assert!(!reader.status().unwrap().online);
            }).await.unwrap();
            let start=Instant::now();drop(reader);assert!(start.elapsed()<Duration::from_secs(4));
        });
    }
}
