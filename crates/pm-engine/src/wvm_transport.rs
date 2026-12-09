//! The WVM owner keeps a single request in flight while processing market facts.
//! This worker only receives already committed, one-use permits.
use super::*;
use pm_journal::PreparedReceipt;
use std::sync::{
    mpsc::{self, Receiver, SyncSender, TryRecvError},
    Arc,
};

pub(super) struct Place {
    pub permit: pm_journal::SendPermit<PlaceOrder>,
    pub sequence: u64,
    pub receipt: PreparedReceipt,
    pub expected: pm_venue::ExpectedSignedOrder,
    pub clock: pm_venue::TimeLease,
    pub stop: pm_journal::StopFence,
    pub market: pm_venue::MarketOrder,
}

pub(super) enum Request {
    Place(Box<Place>),
    Cancel {
        permit: pm_journal::SendPermit<CancelOrder>,
        binding: pm_venue::RequestBinding,
        hash: [u8; 32],
        timestamp: u64,
    },
    Lookup {
        hash: [u8; 32],
        timestamp: u64,
    },
}

struct Completed {
    result: pm_venue::Result<pm_venue::Exchange>,
    operation: &'static str,
    id: u64,
    started: Instant,
    received: Instant,
    wall_ms: Option<u64>,
}

pub(super) struct Worker {
    input: Option<SyncSender<(u64, Request)>>,
    output: Receiver<Completed>,
    thread: Option<std::thread::JoinHandle<()>>,
    pending: bool,
}

impl Worker {
    pub fn start(client: Arc<pm_venue::ClobClient>, wake: std::thread::Thread) -> Result<Self> {
        let (input, jobs) = mpsc::sync_channel::<(u64, Request)>(1);
        let (completed, output) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("pm-wvm-http".into())
            .spawn(move || {
                while let Ok((id, request)) = jobs.recv() {
                    let started = Instant::now();
                    let (operation, result) = match request {
                        Request::Place(place) => {
                            let Place {
                                permit,
                                sequence,
                                receipt,
                                expected,
                                clock,
                                stop,
                                market,
                            } = *place;
                            (
                                "POST",
                                client.post_with_market(
                                    permit,
                                    sequence,
                                    pm_venue::PostAuthorization {
                                        receipt: &receipt,
                                        expected: &expected,
                                        stop: &stop,
                                    },
                                    &clock,
                                    market,
                                ),
                            )
                        }
                        Request::Cancel {
                            permit,
                            binding,
                            hash,
                            timestamp,
                        } => ("DELETE", client.cancel(permit, &binding, hash, timestamp)),
                        Request::Lookup { hash, timestamp } => ("GET", client.get(hash, timestamp)),
                    };
                    let received = Instant::now();
                    let wall_ms = pm_venue::wall_time_ns().ok().map(|ns| ns / 1_000_000);
                    if completed
                        .try_send(Completed {
                            result,
                            operation,
                            id,
                            started,
                            received,
                            wall_ms,
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake.unpark();
                }
            })?;
        Ok(Self {
            input: Some(input),
            output,
            thread: Some(thread),
            pending: false,
        })
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn send(&mut self, id: u64, request: Request) -> Result<()> {
        require(!self.pending, "WVM transport request already pending")?;
        self.input
            .as_ref()
            .ok_or(Error::Invalid("WVM transport closed"))?
            .try_send((id, request))
            .map_err(|_| Error::Invalid("WVM transport queue"))?;
        self.pending = true;
        Ok(())
    }

    fn take(&mut self) -> Result<Option<Completed>> {
        match self.output.try_recv() {
            Ok(result) => {
                self.pending = false;
                Ok(Some(result))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Error::Invalid("WVM transport worker stopped")),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.input.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Engine {
    pub(super) fn wvm_transport_pending(&self) -> bool {
        self.wvm_transport.as_ref().is_some_and(Worker::pending)
    }

    pub(super) fn complete_wvm_transport(&mut self) -> Result<bool> {
        let Some(result) = self
            .wvm_transport
            .as_mut()
            .map(Worker::take)
            .transpose()?
            .flatten()
        else {
            return Ok(false);
        };
        let seen = self.btc5_audit_seen_wall(result.received, result.started, result.wall_ms);
        if result.operation == "POST" {
            self.check_runtime_clock()?;
        }
        let reply = transport::reply(result.id, result.result?);
        self.record_reply_seen(reply, seen)?;
        self.stop.check()?;
        Ok(true)
    }
}
