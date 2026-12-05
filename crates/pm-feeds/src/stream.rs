//! Bounded public reader; the service owner alone journals and folds its messages.
//! Mutex guards status and nonblocking reset admission, never network or disk I/O.
pub use crate::stream_config::StreamConfig;
use crate::ws::Connection;
use crate::{stream_config::Endpoint, stream_proxy::Proxy};
use crate::{Error, Result, StreamEvent, FRAME_LIMIT};
use futures_util::{SinkExt, StreamExt};
use pm_types::InstrumentId;
use serde::Serialize;
use std::{
    sync::{
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_tungstenite::tungstenite::Message;

const QUEUE: usize = 64;
const BTC5_QUEUE: usize = 256;
const BTC5_PUBLICATION_WAIT: Duration = Duration::from_millis(50);
const WAIT: Duration = Duration::from_millis(100);
const NETWORK: Duration = Duration::from_secs(3);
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
async fn connect(
    endpoint: &Endpoint,
    proxy: Option<&Proxy>,
    subscription: &str,
) -> std::result::Result<Connection, &'static str> {
    let mut connection = crate::ws::dial(
        &endpoint.url,
        &endpoint.host,
        endpoint.port,
        endpoint.tls,
        proxy,
        FRAME_LIMIT,
    )
    .await
    .map_err(|error| error.code)?;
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
async fn publish(
    events: &SyncSender<Delivery>,
    event: StreamEvent,
    requests: &Receiver<Control>,
    max_wait: Duration,
) -> std::result::Result<(), &'static str> {
    let generation = event.generation();
    let mut delivery = Delivery {
        event,
        received: Instant::now(),
    };
    let started = Instant::now();
    loop {
        match events.try_send(delivery) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Disconnected(_)) => return Err("stream-backpressure"),
            Err(TrySendError::Full(value)) => delivery = value,
        }
        if started.elapsed() >= max_wait {
            return Err("stream-backpressure");
        }
        match control(requests, generation) {
            Err(()) => return Err("stream-stopped"),
            Ok(true) => return Err("stream-resnapshot"),
            Ok(false) => {}
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}
async fn receive(
    connection: &mut Connection,
    generation: u64,
    events: &SyncSender<Delivery>,
    requests: &Receiver<Control>,
    publication_wait: Duration,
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
                    requests,
                    publication_wait,
                )
                .await?;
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
    publication_wait: Duration,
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
                    match publish(
                        &events,
                        StreamEvent::Connected { generation },
                        &requests,
                        publication_wait,
                    )
                    .await
                    {
                        Err(code) => Err(code),
                        Ok(()) => {
                            let connected = Instant::now();
                            let result = receive(
                                &mut connection,
                                generation,
                                &events,
                                &requests,
                                publication_wait,
                            )
                            .await;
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
        Self::start_with_queue(config, instrument, QUEUE, Duration::ZERO)
    }
    /// Absorb a bounded BTC5 burst while the single account owner is syncing.
    /// Preserve receipt time and ordering. A sustained stall still fences the book.
    pub fn start_btc5(config: &StreamConfig, instrument: InstrumentId) -> Result<Self> {
        Self::start_with_queue(config, instrument, BTC5_QUEUE, BTC5_PUBLICATION_WAIT)
    }
    /// Recorder-only admission: the same 64-slot queue may wait up to 500 ms for
    /// consumption before disconnecting. Receipt clocks precede this wait.
    pub fn start_recording(config: &StreamConfig, instrument: InstrumentId) -> Result<Self> {
        Self::start_with_queue(config, instrument, QUEUE, Duration::from_millis(500))
    }
    fn start_with_queue(
        config: &StreamConfig,
        instrument: InstrumentId,
        capacity: usize,
        publication_wait: Duration,
    ) -> Result<Self> {
        config.binding(instrument)?;
        let endpoint = Endpoint::new(&config.endpoint)?;
        let proxy = config.proxy.as_deref().map(Proxy::parse).transpose()?;
        let mut buffer = [0; 78];
        let asset = instrument
            .write_decimal(&mut buffer)
            .map_err(|_| Error::Field("stream instrument"))?;
        let subscription = serde_json::json!({"type":"market","assets_ids":[asset]}).to_string();
        let (events, receiver) = mpsc::sync_channel(capacity);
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
                    publication_wait,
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
impl MarketStream {
    /// Signal every reader in a retiring group before joining any one reader.
    pub fn request_stop(&mut self) {
        self.requests.take();
    }
    /// Stop the producer before draining its bounded queue. Allows a recorder to
    /// put an explicit end boundary after every delivery it actually received.
    pub fn finish(&mut self) -> Result<Vec<Delivery>> {
        self.request_stop();
        if let Some(join) = self.join.take() {
            join.join()
                .map_err(|_| Error::Transport("stream worker panicked"))?;
        }
        Ok(self.events.try_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn btc5_queue_keeps_all_updates_in_a_burst_larger_than_the_legacy_queue() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (events, received) = mpsc::sync_channel(BTC5_QUEUE);
            let (_control, requests) = mpsc::sync_channel(1);
            let sent = 192;
            for sequence in 1..=sent {
                publish(
                    &events,
                    StreamEvent::Frame {
                        generation: 1,
                        sequence,
                        received_ns: sequence,
                        text: "{}".into(),
                    },
                    &requests,
                    BTC5_PUBLICATION_WAIT,
                )
                .await
                .unwrap();
            }
            for sequence in 1..=sent {
                let event = received.try_recv().unwrap().event;
                assert!(
                    matches!(event, StreamEvent::Frame { sequence: value, received_ns, .. }
                    if value == sequence && received_ns == sequence)
                );
            }
            assert!(received.try_recv().is_err());
        });
    }
    #[test]
    fn recorder_publication_wait_is_bounded_cancellable_and_keeps_receipt_time() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (events, received) = mpsc::sync_channel(1);
            let (commands, control) = mpsc::sync_channel(1);
            events
                .try_send(Delivery {
                    event: StreamEvent::Connected { generation: 1 },
                    received: Instant::now(),
                })
                .unwrap();
            let event = || StreamEvent::Connected { generation: 2 };
            assert_eq!(
                publish(&events, event(), &control, Duration::ZERO).await,
                Err("stream-backpressure")
            );
            let consume = async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let at = Instant::now();
                received.try_recv().unwrap();
                at
            };
            let (result, release) = futures_util::future::join(
                publish(&events, event(), &control, Duration::from_millis(500)),
                consume,
            )
            .await;
            assert!(result.is_ok());
            let delivered = received.try_recv().unwrap();
            assert!(delivered.received <= release);
            events.try_send(delivered).unwrap();
            assert_eq!(
                publish(&events, event(), &control, Duration::from_millis(1)).await,
                Err("stream-backpressure")
            );
            commands.try_send(Control::Reset(2)).unwrap();
            assert_eq!(
                publish(&events, event(), &control, Duration::from_millis(500)).await,
                Err("stream-resnapshot")
            );
            drop(commands);
            assert_eq!(
                publish(&events, event(), &control, Duration::from_millis(500)).await,
                Err("stream-stopped")
            );
        });
    }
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
