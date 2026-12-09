//! Authenticated account updates are hints for reads; they never book money.
use crate::{spot_stream, ws, Error, Result, FRAME_LIMIT};
use futures_util::SinkExt;
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::Message;
use zeroize::Zeroizing;

const HOST: &str = "ws-subscriptions-clob.polymarket.com";
const URL: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/user";

pub enum UserOrderHint {
    Refresh,
    Order([u8; 32]),
}

pub struct UserOrderStream {
    stop: Arc<AtomicBool>,
    hints: Receiver<UserOrderHint>,
    worker: Option<JoinHandle<()>>,
}

fn hash(value: &Value) -> Option<[u8; 32]> {
    let mut result = [0; 32];
    hex::decode_to_slice(value.as_str()?.strip_prefix("0x")?, &mut result).ok()?;
    Some(result)
}

fn order_hints(text: &str) -> Vec<[u8; 32]> {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    let entries = value
        .as_array()
        .map_or(std::slice::from_ref(&value), Vec::as_slice);
    for event in entries.iter().take(64) {
        let (event_type, event) = if event.get("topic").and_then(Value::as_str) == Some("user") {
            (
                event.get("type").and_then(Value::as_str),
                event.get("payload").unwrap_or(event),
            )
        } else {
            (event.get("event_type").and_then(Value::as_str), event)
        };
        match event_type {
            Some("order") => hints.extend(event.get("id").and_then(hash)),
            Some("trade") => {
                hints.extend(event.get("taker_order_id").and_then(hash));
                if let Some(rows) = event.get("maker_orders").and_then(Value::as_array) {
                    hints.extend(
                        rows.iter()
                            .take(64)
                            .filter_map(|order| order.get("order_id").and_then(hash)),
                    );
                }
            }
            _ => {}
        }
        if hints.len() >= 64 {
            hints.truncate(64);
            break;
        }
    }
    hints
}

fn publish(hints: &SyncSender<UserOrderHint>, wake: &thread::Thread, hint: UserOrderHint) {
    if hints.try_send(hint).is_ok() {
        wake.unpark();
    }
}

async fn listen(
    subscription: &str,
    hints: &SyncSender<UserOrderHint>,
    wake: &thread::Thread,
    stop: &AtomicBool,
) -> Result<()> {
    let mut socket = tokio::time::timeout(
        Duration::from_secs(4),
        ws::dial(URL, HOST, 443, true, None, FRAME_LIMIT),
    )
    .await
    .map_err(|_| Error::Transport("user order connection deadline"))?
    .map_err(|_| Error::Transport("user order connection failed"))?;
    tokio::time::timeout(
        Duration::from_secs(2),
        socket.send(Message::text(subscription.to_owned())),
    )
    .await
    .map_err(|_| Error::Transport("user order subscription deadline"))?
    .map_err(|_| Error::Transport("user order subscription failed"))?;
    publish(hints, wake, UserOrderHint::Refresh);
    let mut ping = Instant::now();
    let mut last = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if ping.elapsed() >= Duration::from_secs(10) {
            tokio::time::timeout(Duration::from_secs(2), socket.send(Message::text("PING")))
                .await
                .map_err(|_| Error::Transport("user order ping deadline"))?
                .map_err(|_| Error::Transport("user order ping failed"))?;
            ping = Instant::now();
        }
        if let Ok(frame) =
            tokio::time::timeout(Duration::from_millis(250), spot_stream::text(&mut socket)).await
        {
            if let Some(text) = frame? {
                last = Instant::now();
                for order in order_hints(&text) {
                    publish(hints, wake, UserOrderHint::Order(order));
                }
            }
        }
        if last.elapsed() >= Duration::from_secs(30) {
            return Err(Error::Transport("user order stream timed out"));
        }
    }
    Ok(())
}

impl UserOrderStream {
    pub fn start(subscription: Zeroizing<String>, wake: thread::Thread) -> Result<Self> {
        let runtime = spot_stream::runtime()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (output, hints) = mpsc::sync_channel(64);
        let worker = thread::Builder::new()
            .name("pm-wvm-user-orders".into())
            .spawn(move || {
                let mut backoff = 250u64;
                while !stopping.load(Ordering::Relaxed) {
                    let started = Instant::now();
                    let _ = runtime.block_on(listen(&subscription, &output, &wake, &stopping));
                    if stopping.load(Ordering::Relaxed) {
                        break;
                    }
                    if started.elapsed() >= Duration::from_secs(30) {
                        backoff = 250;
                    }
                    thread::park_timeout(Duration::from_millis(backoff));
                    backoff = backoff.saturating_mul(2).min(8_000);
                }
                runtime.shutdown_background();
            })
            .map_err(|_| Error::Transport("user order worker start"))?;
        Ok(Self {
            stop,
            hints,
            worker: Some(worker),
        })
    }

    pub fn take(&self) -> Option<UserOrderHint> {
        self.hints.try_recv().ok()
    }
}

impl Drop for UserOrderStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn extracts_only_valid_order_hashes_from_orders_and_trades() {
        let order = format!("0x{}", "ab".repeat(32));
        let maker = format!("0x{}", "cd".repeat(32));
        let event = serde_json::json!([
            {"event_type":"order","id":order},
            {"event_type":"trade","taker_order_id":order,"maker_orders":[{"order_id":maker},{"order_id":"invalid"}]},
            {"event_type":"book","id":order}
        ]);
        assert_eq!(
            super::order_hints(&event.to_string()),
            [[0xab; 32], [0xab; 32], [0xcd; 32]]
        );
    }
}
