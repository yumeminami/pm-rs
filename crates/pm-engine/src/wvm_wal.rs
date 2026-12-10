//! One WVM order sync at a time. No order can reach the transport before the
//! original journal writer accepts the durable proof from this worker.
use super::*;
use pm_journal::{BackgroundCommit, DurableRound, Outbox, PreparedReceipt};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::Duration;
type CommitResult = (
    std::result::Result<DurableRound, pm_journal::JournalError>,
    Instant,
    Instant,
);

pub(super) struct PreparationTiming {
    pub started_ms: Option<u64>,
    pub first_checks: Duration,
    pub sign: Duration,
    pub post_sign_to_wal: Duration,
    pub post_sign_checks: Duration,
    pub final_gate: Duration,
}

pub(super) struct WalTiming {
    pub queue: Duration,
    pub io: Duration,
    pub pickup: Duration,
}
pub(super) struct Placement {
    pub input: Input,
    pub hash: [u8; 32],
    pub sequence: u64,
    pub receipt: PreparedReceipt,
    pub outbox: Outbox<PlaceOrder>,
    pub expected: pm_venue::ExpectedSignedOrder,
    pub gate: pm_venue::PostGate,
    pub clock: pm_venue::TimeLease,
    pub market: pm_venue::MarketOrder,
    pub timing: PreparationTiming,
    pub cached: bool,
}

pub(super) struct Worker {
    jobs: Option<SyncSender<BackgroundCommit>>,
    results: Receiver<CommitResult>,
    thread: Option<std::thread::JoinHandle<()>>,
    pending: Option<(Placement, Instant)>,
}

impl Worker {
    pub fn start(wake: std::thread::Thread) -> Result<Self> {
        let (jobs, work) = mpsc::sync_channel::<BackgroundCommit>(1);
        let (completed, results) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("pm-wvm-wal".into())
            .spawn(move || {
                while let Ok(job) = work.recv() {
                    let started = Instant::now();
                    let durable = job.persist();
                    if completed
                        .try_send((durable, started, Instant::now()))
                        .is_err()
                    {
                        break;
                    }
                    wake.unpark();
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            results,
            thread: Some(thread),
            pending: None,
        })
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn submit(&mut self, job: BackgroundCommit, placement: Placement) -> Result<()> {
        require(
            self.pending.is_none(),
            "WVM durable placement already pending",
        )?;
        let submitted = Instant::now();
        self.jobs
            .as_ref()
            .ok_or(Error::Invalid("WVM journal worker closed"))?
            .try_send(job)
            .map_err(|_| Error::Invalid("WVM journal queue"))?;
        self.pending = Some((placement, submitted));
        Ok(())
    }

    fn take(&mut self) -> Result<Option<(DurableRound, Placement, WalTiming)>> {
        match self.results.try_recv() {
            Ok((result, started, persisted)) => {
                let (placement, submitted) = self
                    .pending
                    .take()
                    .ok_or(Error::Invalid("WVM journal result without placement"))?;
                Ok(Some((
                    result?,
                    placement,
                    WalTiming {
                        queue: started - submitted,
                        io: persisted - started,
                        pickup: persisted.elapsed(),
                    },
                )))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Error::Invalid("WVM journal worker stopped")),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Engine {
    pub(super) fn wvm_wal_pending(&self) -> bool {
        self.wvm_wal.as_ref().is_some_and(Worker::pending)
    }

    pub(super) fn complete_wvm_wal(&mut self) -> Result<bool> {
        let Some((round, mut placement, timing)) = self
            .wvm_wal
            .as_mut()
            .map(Worker::take)
            .transpose()?
            .flatten()
        else {
            return Ok(false);
        };
        let apply_start = Instant::now();
        let proof = self.writer.finish_background_commit(round)?;
        self.account
            .prepared(placement.input.clone(), placement.hash)?;
        self.account
            .execution
            .order_mut(&placement.input.id)
            .ok_or(Error::Invalid("prepared WVM order"))?
            .prepared_request = Some(pm_venue::RequestBinding::prepared(
            placement.sequence,
            &placement.receipt,
        ));
        checkpoint("after-prepared-commit")?;
        self.btc5_log_wvm_prepared(
            placement.input.id,
            placement.timing,
            placement.cached,
            timing,
            apply_start.elapsed(),
        );
        let mut permits = placement
            .outbox
            .release(&proof)
            .map_err(|_| Error::Invalid("WVM outbox proof"))?;
        require(permits.len() == 1, "WVM place permit count")?;
        let permit = permits
            .pop()
            .ok_or(Error::Invalid("missing WVM place permit"))?;
        self.wvm_transport
            .as_mut()
            .ok_or(Error::Invalid("WVM transport missing"))?
            .send(
                placement.input.id,
                wvm_transport::Request::Place(Box::new(wvm_transport::Place {
                    permit,
                    sequence: placement.sequence,
                    receipt: placement.receipt,
                    expected: placement.expected,
                    gate: placement.gate,
                    clock: placement.clock,
                    stop: self.stop.clone(),
                    market: placement.market,
                })),
            )?;
        Ok(true)
    }
}
