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
    pub gate: pm_venue::PostGate,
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
    operation: pm_venue::Operation,
    id: u64,
    started: Instant,
    received: Instant,
    wall_ms: Option<u64>,
    first_write_ms: Option<u64>,
}

pub(super) struct Worker {
    input: Option<SyncSender<(u64, Request)>>,
    output: Receiver<Completed>,
    thread: Option<std::thread::JoinHandle<()>>,
    pending: bool,
    gate: Option<(u64, pm_venue::PostGate)>,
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
                    let post_gate = match &request {
                        Request::Place(p) => Some(p.gate.clone()),
                        _ => None,
                    };
                    let (operation, result) = match request {
                        Request::Place(place) => {
                            let Place {
                                permit,
                                sequence,
                                receipt,
                                expected,
                                gate,
                                clock,
                                stop,
                                market,
                            } = *place;
                            (
                                pm_venue::Operation::Post,
                                client.post_with_market_gate(
                                    permit,
                                    sequence,
                                    pm_venue::PostAuthorization {
                                        receipt: &receipt,
                                        expected: &expected,
                                        stop: &stop,
                                    },
                                    &clock,
                                    market,
                                    Some(&gate),
                                ),
                            )
                        }
                        Request::Cancel {
                            permit,
                            binding,
                            hash,
                            timestamp,
                        } => (
                            pm_venue::Operation::Delete,
                            client.cancel(permit, &binding, hash, timestamp),
                        ),
                        Request::Lookup { hash, timestamp } => {
                            (pm_venue::Operation::Get, client.get(hash, timestamp))
                        }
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
                            first_write_ms: post_gate.and_then(|g| g.first_write_ms()),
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
            gate: None,
        })
    }

    pub fn revoke(&self) {
        if let Some((_, gate)) = &self.gate {
            gate.revoke();
        }
    }
    pub fn recheck(&self, account: &Account) {
        if let Some((id, gate)) = &self.gate {
            if !matches!(account.wvm_position_current(*id), Ok(true))
                || account.alarm
                || account.financial_pending()
                || account
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.paused || r.cancel_all)
                || account
                    .automation
                    .as_ref()
                    .is_none_or(|s| !s.wvm_target_active(*id))
            {
                gate.revoke();
            }
        }
    }
    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn send(&mut self, id: u64, request: Request) -> Result<()> {
        require(!self.pending, "WVM transport request already pending")?;
        if let Request::Place(place) = &request {
            self.gate = Some((id, place.gate.clone()));
        }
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
                self.gate = None;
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

    pub(super) fn complete_wvm_transport(&mut self) -> Result<Option<pm_venue::Operation>> {
        let Some(result) = self
            .wvm_transport
            .as_mut()
            .map(Worker::take)
            .transpose()?
            .flatten()
        else {
            return Ok(None);
        };
        if let Some(ms) = result.first_write_ms {
            self.btc5_log_first_write(result.id, ms);
        }
        if matches!(
            result.result,
            Err(pm_venue::Error::Field(pm_venue::LOCAL_POST_WITHHELD))
        ) && result.operation == pm_venue::Operation::Post
        {
            self.withhold_wvm(result.id, true, pm_venue::wall_time_ns()? / 1_000_000)?;
            return Ok(Some(result.operation));
        }
        let seen = self.btc5_audit_seen_wall(result.received, result.started, result.wall_ms);
        if result.operation == pm_venue::Operation::Post {
            self.check_runtime_clock()?;
        }
        let reply = transport::reply(result.id, result.result?);
        self.record_reply_seen(reply, seen)?;
        self.stop.check()?;
        Ok(Some(result.operation))
    }
}

/// A local terminal decision. A transport failure after handoff cannot produce this record.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Withheld {
    wvm_local_withheld: u64,
    at_ms: u64,
    order_hash: [u8; 32],
    prepared: Option<pm_venue::RequestBinding>,
}
impl Withheld {
    fn validate(&self, account: &Account) -> Result<()> {
        let id = self.wvm_local_withheld;
        let planned = account
            .wvm_plan_at(id)
            .ok_or(Error::Invalid("withheld WVM plan"))?;
        require(
            account
                .automation
                .as_ref()
                .is_some_and(|s| s.config.wvm_btc5())
                && self.at_ms >= planned
                && (self.prepared.is_some()
                    || account
                        .wvm_send_deadline(id)
                        .is_some_and(|d| self.at_ms > d)),
            "withheld WVM scope",
        )?;
        let order = account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("withheld WVM order"))?;
        require(
            order.unsigned == self.prepared.is_none()
                && order.hash == self.order_hash
                && order.prepared_request == self.prepared
                && order.cancel_request.is_none()
                && order.receipt_source.is_none()
                && order.state() == pm_oms::OrderState::Unknown
                && order.matched() == 0,
            "withheld WVM identity/state",
        )?;
        Ok(())
    }
    pub(super) fn apply(&self, account: &mut Account) -> Result<()> {
        self.validate(account)?;
        let order = account
            .execution
            .order_mut(&self.wvm_local_withheld)
            .ok_or(Error::Invalid("withheld WVM order"))?;
        order.cancel_confirmed()
    }
}
impl Engine {
    pub(super) fn withhold_wvm(&mut self, id: u64, prepared: bool, at_ms: u64) -> Result<()> {
        let order = self
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("withheld WVM identity"))?;
        require(
            order.prepared_request.is_some() == prepared,
            "withheld WVM stage",
        )?;
        let record = Withheld {
            wvm_local_withheld: id,
            order_hash: order.hash,
            prepared: order.prepared_request.clone(),
            at_ms,
        };
        record.validate(&self.account)?;
        append(&mut self.writer, 13, &record)?;
        commit(&mut self.writer)?;
        record.apply(&mut self.account)?;
        let age = self
            .account
            .wvm_plan_at(id)
            .and_then(|t| at_ms.checked_sub(t));
        eprintln!(
            "WVM LOCAL_WITHHELD id={id} prepared={prepared} abandoned_age_ms={}",
            age.map_or_else(|| "-".into(), |n| n.to_string())
        );
        Ok(())
    }
}
