//! One bounded HTTP worker returns public facts; it owns no account or writer.
//! Dropping receivers before joining prevents a full reply queue from deadlocking.
use super::lifecycle::Policy;
use crate::{Error, Result};
use pm_feeds::{LifecycleClient, LifecycleReply, LifecycleRequest};
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{self, JoinHandle},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
pub struct Delivery {
    pub reply: LifecycleReply,
    pub received_ms: u64,
    pub received: Instant,
}
pub struct Worker {
    requests: Option<SyncSender<LifecycleRequest>>,
    replies: Option<Receiver<Result<Delivery>>>,
    worker: Option<JoinHandle<()>>,
    pub pending: bool,
}
impl Worker {
    pub fn new(policy: &Policy, proxy: Option<&str>) -> Result<Self> {
        let client = LifecycleClient::with_proxy(&policy.gamma_origin, &policy.data_origin, proxy)?;
        let (requests, rx) = mpsc::sync_channel(1);
        let (tx, replies) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("market-lifecycle".into())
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
        })
    }
    pub fn take(&mut self) -> Result<Option<Delivery>> {
        match self
            .replies
            .as_ref()
            .ok_or(Error::Invalid("lifecycle receiver"))?
            .try_recv()
        {
            Ok(result) => {
                self.pending = false;
                result.map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(Error::Invalid("lifecycle worker disconnected"))
            }
        }
    }
    pub fn submit(&mut self, request: LifecycleRequest) -> Result<()> {
        crate::require(!self.pending, "lifecycle worker already pending")?;
        self.requests
            .as_ref()
            .ok_or(Error::Invalid("lifecycle sender"))?
            .try_send(request)
            .map_err(|_| Error::Invalid("lifecycle worker unavailable"))?;
        self.pending = true;
        Ok(())
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        self.replies.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
