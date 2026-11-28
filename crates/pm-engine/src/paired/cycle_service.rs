//! A single bounded HTTP worker; the durable owner never waits for its responses.
use super::{cycle::Policy, owner::Owner, state::Input};
use crate::{Error, Result};
use pm_feeds::{LifecycleClient, LifecycleReply, LifecycleRequest};
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
struct Delivery {
    reply: LifecycleReply,
    received_ms: u64,
    received: Instant,
}
pub(super) struct Service {
    requests: Option<SyncSender<LifecycleRequest>>,
    replies: Option<Receiver<Result<Delivery>>>,
    worker: Option<JoinHandle<()>>,
    pending: bool,
    last: Instant,
    discovery: usize,
    resolution: usize,
    resolve_next: bool,
}
impl Service {
    pub fn new(policy: &Policy) -> Result<Self> {
        let client = LifecycleClient::new(&policy.gamma_origin, &policy.data_origin)?;
        let (requests, rx) = mpsc::sync_channel(1);
        let (tx, replies) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("paired-lifecycle".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    let result = (|| {
                        let reply = client.read(request)?;
                        let received = Instant::now();
                        let received_ms = u64::try_from(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map_err(|_| Error::Invalid("paired lifecycle clock"))?
                                .as_millis(),
                        )
                        .map_err(|_| Error::Invalid("paired lifecycle clock"))?;
                        Ok(Delivery {
                            reply,
                            received_ms,
                            received,
                        })
                    })();
                    if tx.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            replies: Some(replies),
            worker: Some(worker),
            pending: false,
            last: Instant::now(),
            discovery: 0,
            resolution: 0,
            resolve_next: false,
        })
    }
    pub fn step(&mut self, owner: &mut Owner, now: &impl Fn() -> Result<u64>) -> Result<()> {
        let delivery = match self
            .replies
            .as_ref()
            .ok_or(Error::Invalid("paired lifecycle receiver"))?
            .try_recv()
        {
            Ok(d) => Some(d),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(Error::Invalid("paired lifecycle worker disconnected"))
            }
        };
        if let Some(result) = delivery {
            self.pending = false;
            let d = result?;
            owner.input(
                now()?,
                Input::CycleReply {
                    reply: d.reply,
                    received_ms: d.received_ms,
                    age_ms: u64::try_from(d.received.elapsed().as_millis())
                        .map_err(|_| Error::Invalid("paired lifecycle age"))?,
                },
            )?;
        }
        if self.pending || self.last.elapsed() < Duration::from_secs(2) {
            return Ok(());
        }
        let cycle = owner
            .state
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("paired lifecycle state"))?;
        let resolutions = cycle.resolutions(now()?);
        let discoveries = cycle.policy.discovery(now()?)?;
        let (choices, cursor) = if self.resolve_next && !resolutions.is_empty() {
            (&resolutions, &mut self.resolution)
        } else {
            (&discoveries, &mut self.discovery)
        };
        let request = choices
            .get(
                cursor
                    .checked_rem(choices.len())
                    .ok_or(Error::Invalid("paired empty lifecycle schedule"))?,
            )
            .ok_or(Error::Invalid("paired lifecycle request"))?
            .clone();
        *cursor = cursor.saturating_add(1);
        self.resolve_next = !self.resolve_next;
        self.requests
            .as_ref()
            .ok_or(Error::Invalid("paired lifecycle sender"))?
            .try_send(request)
            .map_err(|_| Error::Invalid("paired lifecycle worker unavailable"))?;
        self.pending = true;
        self.last = Instant::now();
        Ok(())
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.requests.take();
        self.replies.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
