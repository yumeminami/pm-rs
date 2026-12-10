//! Authenticated account updates are hints for reads; they never book money.
use crate::{spot_stream, ws, Error, Result, FRAME_LIMIT};
use futures_util::SinkExt;
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::Message;
use zeroize::Zeroizing;

const HOST: &str = "ws-subscriptions-clob.polymarket.com";
const URL: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/user";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserOrderHint {
    Refresh,
    Order([u8; 32]),
}

pub struct UserOrderStream {
    stop: Arc<AtomicBool>,
    hints: Arc<Mailbox>,
    worker: Option<JoinHandle<()>>,
}

fn hash(value: &Value) -> Option<[u8; 32]> {
    let mut result = [0; 32];
    hex::decode_to_slice(value.as_str()?.strip_prefix("0x")?, &mut result).ok()?;
    Some(result)
}

fn order_hints(text: &str) -> Vec<UserOrderHint> {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    let entries = value
        .as_array()
        .map_or(std::slice::from_ref(&value), Vec::as_slice);
    if entries.len() > 64 {
        return vec![UserOrderHint::Refresh];
    }
    for event in entries {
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
                    if rows.len() > 64 {
                        return vec![UserOrderHint::Refresh];
                    }
                    hints.extend(
                        rows.iter()
                            .filter_map(|order| order.get("order_id").and_then(hash)),
                    );
                }
            }
            _ => {}
        }
        if hints.len() > 64 {
            return vec![UserOrderHint::Refresh];
        }
    }
    hints.into_iter().map(UserOrderHint::Order).collect()
}

// Keep the publication and the owner's watermark under one lock. Overflow
// requires a full account refresh; it can never silently lose a fill hint.
#[derive(Default)]
struct Hints {
    revision: u64,
    refresh: u64,
    recent: std::collections::VecDeque<(u64, [u8; 32])>,
}
#[derive(Default)]
struct Mailbox(Mutex<Hints>);

impl Mailbox {
    fn publish(&self, hint: UserOrderHint) {
        let mut h = self.0.lock().unwrap_or_else(|e| e.into_inner());
        h.revision = h.revision.saturating_add(1);
        let revision = h.revision;
        match hint {
            UserOrderHint::Refresh => {
                h.refresh = revision;
                h.recent.clear();
            }
            UserOrderHint::Order(hash) => {
                if h.recent.len() == 64 {
                    if let Some((lost, _)) = h.recent.pop_front() {
                        h.refresh = h.refresh.max(lost);
                    }
                }
                h.recent.push_back((revision, hash));
            }
        }
    }
    fn current(&self, since: u64, owned: &[[u8; 32]]) -> bool {
        let h = self.0.lock().unwrap_or_else(|e| e.into_inner());
        h.revision != u64::MAX
            && h.refresh <= since
            && !h
                .recent
                .iter()
                .rev()
                .take_while(|(seq, _)| *seq > since)
                .any(|(_, hash)| owned.contains(hash))
    }
}
#[derive(Clone)]
pub struct UserOrderWatermark {
    hints: Arc<Mailbox>,
    revision: u64,
}
impl UserOrderWatermark {
    pub fn current(&self, owned: &[[u8; 32]]) -> bool {
        self.hints.current(self.revision, owned)
    }
}
fn publish(hints: &Mailbox, wake: &thread::Thread, hint: UserOrderHint) {
    hints.publish(hint);
    wake.unpark();
}

async fn listen(
    subscription: &str,
    hints: &Mailbox,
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
                for hint in order_hints(&text) {
                    publish(hints, wake, hint);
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
        let hints = Arc::new(Mailbox::default());
        let output = Arc::clone(&hints);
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

    pub fn since(&self, since: u64) -> (u64, Vec<UserOrderHint>, UserOrderWatermark) {
        let h = self.hints.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut updates = Vec::new();
        if h.refresh > since {
            updates.push(UserOrderHint::Refresh);
        } else {
            updates.extend(
                h.recent
                    .iter()
                    .filter(|(s, _)| *s > since)
                    .map(|(_, hash)| UserOrderHint::Order(*hash)),
            );
        }
        (
            h.revision,
            updates,
            UserOrderWatermark {
                hints: Arc::clone(&self.hints),
                revision: h.revision,
            },
        )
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
    fn oversized_venue_batch_requests_full_reconciliation() {
        let orders = vec![serde_json::json!({"order_id": "ignored"}); 65];
        let trade = serde_json::json!({"event_type":"trade","maker_orders":orders});
        assert_eq!(
            super::order_hints(&trade.to_string()),
            [super::UserOrderHint::Refresh]
        );
    }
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
            [[0xab; 32], [0xab; 32], [0xcd; 32]].map(super::UserOrderHint::Order)
        );
    }
}

#[cfg(test)]
#[test]
fn watermark_observes_concurrent_owned_hint_and_overflow() {
    let hints = Arc::new(Mailbox::default());
    let watermark = UserOrderWatermark {
        hints: hints.clone(),
        revision: 0,
    };
    hints.publish(UserOrderHint::Order([1; 32]));
    assert!(watermark.current(&[[2; 32]]));
    hints.publish(UserOrderHint::Order([2; 32]));
    assert!(!watermark.current(&[[2; 32]]));
    for _ in 0..65 {
        hints.publish(UserOrderHint::Order([3; 32]));
    }
    assert!(!watermark.current(&[[4; 32]]));
}
