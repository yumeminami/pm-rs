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
    resolution: ResolutionCursor,
    resolve_next: bool,
}
impl Service {
    pub fn new(policy: &Policy, proxy: Option<&str>) -> Result<Self> {
        let client = LifecycleClient::with_proxy(&policy.gamma_origin, &policy.data_origin, proxy)?;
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
            resolution: ResolutionCursor::default(),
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
        let at = now()?;
        let pending = cycle.resolutions(at, false);
        let paid = cycle.resolutions(at, true);
        let discoveries = cycle.policy.discovery(at)?;
        let archived = owner.state.history.as_ref().map_or(0, |h| h.markets);
        let choice = if self.resolve_next {
            self.resolution.next(pending.len(), paid.len(), archived)?
        } else {
            None
        };
        let request = match choice {
            Some(ResolutionChoice::Pending(i)) => pending
                .get(i)
                .ok_or(Error::Invalid("paired pending resolution index"))?
                .clone(),
            Some(ResolutionChoice::Paid(i)) => paid
                .get(i)
                .ok_or(Error::Invalid("paired paid resolution index"))?
                .clone(),
            Some(ResolutionChoice::Archived(ordinal)) => {
                let capsule = owner
                    .archive_lookup(super::archive::Key::Ordinal(ordinal))?
                    .ok_or(Error::Invalid("paired archived resolution index"))?;
                LifecycleRequest::Resolve {
                    condition: capsule.tracked.metadata.condition,
                }
            }
            None => {
                let i = self
                    .discovery
                    .checked_rem(discoveries.len())
                    .ok_or(Error::Invalid("paired empty lifecycle schedule"))?;
                self.discovery = i.saturating_add(1);
                discoveries
                    .get(i)
                    .ok_or(Error::Invalid("paired lifecycle request"))?
                    .clone()
            }
        };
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ResolutionCursor {
    pending: usize,
    paid: u64,
    prefer_paid: bool,
}
#[derive(Debug, PartialEq, Eq)]
enum ResolutionChoice {
    Pending(usize),
    Paid(usize),
    Archived(u64),
}
impl ResolutionCursor {
    fn next(
        &mut self,
        pending: usize,
        paid: usize,
        archived: u64,
    ) -> Result<Option<ResolutionChoice>> {
        let resident =
            u64::try_from(paid).map_err(|_| Error::Invalid("paired resolution count"))?;
        let total = super::add(resident, archived)?;
        if total > 0 && (pending == 0 || self.prefer_paid) {
            let index = self
                .paid
                .checked_rem(total)
                .ok_or(Error::Invalid("paired resolution count"))?;
            self.paid = super::add(index, 1)?
                .checked_rem(total)
                .ok_or(Error::Invalid("paired resolution count"))?;
            self.prefer_paid = false;
            Ok(Some(if index < resident {
                ResolutionChoice::Paid(
                    usize::try_from(index)
                        .map_err(|_| Error::Invalid("paired resolution index"))?,
                )
            } else {
                ResolutionChoice::Archived(super::add(
                    index
                        .checked_sub(resident)
                        .ok_or(Error::Invalid("paired resolution index"))?,
                    1,
                )?)
            }))
        } else if pending > 0 {
            let index = self
                .pending
                .checked_rem(pending)
                .ok_or(Error::Invalid("paired resolution count"))?;
            self.pending = index
                .saturating_add(1)
                .checked_rem(pending)
                .ok_or(Error::Invalid("paired resolution count"))?;
            self.prefer_paid = true;
            Ok(Some(ResolutionChoice::Pending(index)))
        } else {
            Ok(None)
        }
    }
}
#[cfg(test)]
mod scheduling_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn paid_history_cannot_starve_pending_conditions_and_every_archive_is_revisited() {
        let mut cursor = ResolutionCursor::default();
        let choices = (0..10)
            .map(|_| cursor.next(3, 3, 1_000_000).unwrap().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            choices,
            vec![
                ResolutionChoice::Pending(0),
                ResolutionChoice::Paid(0),
                ResolutionChoice::Pending(1),
                ResolutionChoice::Paid(1),
                ResolutionChoice::Pending(2),
                ResolutionChoice::Paid(2),
                ResolutionChoice::Pending(0),
                ResolutionChoice::Archived(1),
                ResolutionChoice::Pending(1),
                ResolutionChoice::Archived(2)
            ]
        );
        let mut cursor = ResolutionCursor::default();
        let choices = (0..5)
            .map(|_| cursor.next(0, 0, 3).unwrap().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            choices,
            vec![
                ResolutionChoice::Archived(1),
                ResolutionChoice::Archived(2),
                ResolutionChoice::Archived(3),
                ResolutionChoice::Archived(1),
                ResolutionChoice::Archived(2)
            ]
        );
        assert_eq!(cursor.next(0, 0, 0).unwrap(), None);
        let before = cursor.clone();
        assert!(cursor.next(1, 1, u64::MAX).is_err());
        assert_eq!(cursor, before);
    }
}
