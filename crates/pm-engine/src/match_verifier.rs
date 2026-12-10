//! Reconcile an authenticated MATCHED GTC with a sub-share remainder.
//! The slow reads use a separate connection. Only the account owner journals
//! the terminal decision, after the receipts and wallet open-orders agree.
use super::*;
use crate::model::Order;
use pm_venue::{ClobBinding, ClobClient, OpenOrdersQuery};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::Duration;

pub(super) fn partial_match(reply: &Reply, order: &Order, observation: &Observation) -> bool {
    !order.terminal()
        && reply.method == "GET"
        && reply.auth.as_ref().is_some_and(|a| a.class == "projected")
        && reply.status == 200
        && observation.definitive
        && !observation.alarm
        && order.intent.order_type() == pm_types::OrderType::Gtc
        && observation.matched > 0
        && observation.matched < order.intent.signed_shares().micros()
        && serde_json::from_slice::<serde_json::Value>(&reply.body)
            .is_ok_and(|v| v.get("status").and_then(|s| s.as_str()) == Some("MATCHED"))
}

pub(super) fn remember(
    account: &mut Account,
    reply: &Reply,
    obs: &Observation,
    active: bool,
) -> Result<()> {
    if !(obs.definitive || obs.alarm)
        || !account
            .automation
            .as_ref()
            .is_some_and(|s| s.config.wvm_btc5())
    {
        return Ok(());
    }
    let order = account
        .execution
        .order_mut(&reply.id)
        .ok_or(Error::Invalid("missing WVM order evidence"))?;
    order.last_match_seq = partial_match(reply, order, obs).then_some(obs.response_seq);
    if active {
        order.verify_match = order.last_match_seq.is_some();
    }
    Ok(())
}

fn absent_exact(reply: &Reply) -> bool {
    reply.method == "GET"
        && reply.status == 200
        && reply.error.is_none()
        && reply.auth.as_ref().is_some_and(|a| a.class == "projected")
        && reply.body == b"null"
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    wvm_match_version: u8,
    binding: ClobBinding,
    exact_order: Reply,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_match_seq: Option<u64>,
    // The first authenticated, unfiltered account page. A continuation never proves absence.
    open_order_ids: Vec<String>,
    next_cursor: Option<String>,
}

impl Proof {
    fn decision(&self, a: &Account) -> Result<Option<Observation>> {
        require(
            self.wvm_match_version == 1
                && a.opening.clob.as_ref() == Some(&self.binding)
                && a.automation.as_ref().is_some_and(|s| s.config.wvm_btc5()),
            "WVM match binding",
        )?;
        let reply = &self.exact_order;
        transport::validate_reply(a, reply)?;
        let order = a
            .execution
            .orders()
            .get(&reply.id)
            .ok_or(Error::Invalid("WVM match order"))?;
        let mut observed = classify_order_reply(a, 0, reply, order);
        let qty = observed.matched;
        let booked = order.executed();
        let hash = format!("0x{}", hex::encode(order.hash));
        let archived = absent_exact(reply)
            && !a.alarm
            && !order.terminal()
            && self.previous_match_seq.is_some()
            && self.previous_match_seq == order.last_match_seq
            && qty > 0
            && qty < order.intent.signed_shares().micros();
        if !(partial_match(reply, order, &observed) || archived)
            || self.next_cursor.is_some()
            || self
                .open_order_ids
                .iter()
                .any(|other| other.eq_ignore_ascii_case(&hash))
            || order.receipt_source != Some(true)
            || booked.reversed != 0
            || booked.net != qty
            || booked.gross != qty
            || order.matched() != qty
            || order.discovery.pending()
            || order.discovery.error.is_some()
            || order
                .discovery
                .receipts
                .values()
                .copied()
                .try_fold(0_i64, i64::checked_add)
                != Some(qty)
        {
            return Ok(None);
        }
        observed.definitive = true;
        observed.state = "Matched".into();
        Ok(Some(observed))
    }

    pub(super) fn apply(&self, a: &mut Account) -> Result<()> {
        let obs = self
            .decision(a)?
            .ok_or(Error::Invalid("unconfirmed WVM terminal match"))?;
        a.observe(&obs)?;
        if let Some(order) = a.execution.order_mut(&obs.id) {
            order.verify_match = false;
            order.last_match_seq = None;
        }
        Ok(())
    }
}

struct Job {
    last_match_seq: Option<u64>,
    id: u64,
    hash: [u8; 32],
    timestamp: u64,
}
enum Read {
    Exact(Reply),
    Wallet(Proof),
}
pub(super) struct Worker {
    jobs: SyncSender<Job>,
    replies: Receiver<Result<Read>>,
    busy: bool,
    last: u64,
    due: Instant,
}

impl Worker {
    pub(super) fn start(client: ClobClient) -> Result<Self> {
        let (jobs, work) = mpsc::sync_channel::<Job>(1);
        let (results, replies) = mpsc::sync_channel(1);
        let owner = std::thread::current();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("wvm-match-read".into())
            .spawn(move || {
                while let Ok(job) = work.recv() {
                    let result = (|| {
                        let exact_order = Transport::Authenticated(&client).get(
                            job.id,
                            job.hash,
                            job.timestamp,
                        )?;
                        // Apply LIVE/CANCELED independently of availability of the account list.
                        if !absent_exact(&exact_order)
                            && !serde_json::from_slice::<serde_json::Value>(&exact_order.body)
                                .is_ok_and(|v| {
                                    v.get("status").and_then(|s| s.as_str()) == Some("MATCHED")
                                })
                        {
                            return Ok(Read::Exact(exact_order));
                        }
                        let page = runtime.block_on(
                            client.open_orders(&OpenOrdersQuery::default(), job.timestamp),
                        )?;
                        Ok(Read::Wallet(Proof {
                            wvm_match_version: 1,
                            binding: client.binding().clone(),
                            previous_match_seq: job.last_match_seq,
                            exact_order,
                            open_order_ids: page.orders.into_iter().map(|o| o.id).collect(),
                            next_cursor: page.next_cursor,
                        }))
                    })();
                    if results.send(result).is_err() {
                        break;
                    }
                    owner.unpark();
                }
            })?;
        Ok(Self {
            jobs,
            replies,
            busy: false,
            last: 0,
            due: Instant::now(),
        })
    }

    pub(super) fn advance(&mut self, engine: &mut Engine) -> Result<()> {
        if self.busy {
            let result = match self.replies.try_recv() {
                Ok(proof) => proof,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    return Err(Error::Invalid("WVM match verifier stopped"))
                }
            };
            self.busy = false;
            self.due = Instant::now()
                .checked_add(Duration::from_secs(2))
                .ok_or(Error::Invalid("WVM match retry deadline"))?;
            match result {
                Ok(Read::Wallet(proof)) => self.finish(engine, proof)?,
                Ok(Read::Exact(reply)) => {
                    if engine
                        .account
                        .execution
                        .orders()
                        .get(&reply.id)
                        .is_some_and(|o| o.verify_match && !o.terminal())
                    {
                        engine.record_reply_seen(reply, None)?;
                    }
                }
                Err(err) => eprintln!("WVM match verification deferred for #{}: {err}", self.last),
            }
        }
        if Instant::now() < self.due {
            return Ok(());
        }
        self.due = Instant::now()
            .checked_add(Duration::from_millis(250))
            .ok_or(Error::Invalid("WVM match poll deadline"))?;
        let orders = engine.account.execution.orders();
        let watch = |o: &&Order| o.verify_match && !o.terminal();
        if let Some(o) = orders
            .range((
                std::ops::Bound::Excluded(self.last),
                std::ops::Bound::Unbounded,
            ))
            .map(|(_, o)| o)
            .find(watch)
            .or_else(|| orders.values().find(watch))
        {
            self.jobs
                .try_send(Job {
                    last_match_seq: o.last_match_seq,
                    id: o.input.id,
                    hash: o.hash,
                    timestamp: engine.authentication_timestamp()?,
                })
                .map_err(|_| Error::Invalid("WVM match verifier queue"))?;
            self.last = o.input.id;
            self.busy = true;
        }
        Ok(())
    }

    fn finish(&self, engine: &mut Engine, proof: Proof) -> Result<()> {
        let reply = &proof.exact_order;
        let a = &engine.account;
        let Some(order) = a
            .execution
            .orders()
            .get(&reply.id)
            .filter(|o| o.verify_match && !o.terminal())
        else {
            return Ok(());
        };
        transport::validate_reply(a, reply)?;
        let obs = classify_order_reply(a, 0, reply, order);
        if !(partial_match(reply, order, &obs) || absent_exact(reply))
            || obs.matched != order.matched()
        {
            if obs.definitive || obs.alarm {
                engine.record_reply_seen(proof.exact_order, None)?;
            }
        } else if proof.decision(a)?.is_some() {
            append(&mut engine.writer, 13, &proof)?;
            commit(&mut engine.writer)?;
            proof.apply(&mut engine.account)?;
            engine.wvm_replan = true;
            eprintln!(
                "WVM verified terminal match #{} | {} share micros",
                reply.id, obs.matched
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    #[ignore = "requires the private, copied BTC5 #305 transcript"]
    fn recorded_partial_match_preserves_money_and_replays_once() {
        // Make a private working copy. Engine::load may append recovery records.
        let source = PathBuf::from(std::env::var_os("WVM_MATCH_FIXTURE").unwrap());
        let temporary = super::super::tests::Directory(
            std::env::temp_dir().join(format!("wvm-match-replay-{}", std::process::id())),
        );
        fs::create_dir(&temporary.0).unwrap();
        let path = temporary.0.join("journal");
        assert!(std::process::Command::new("cp")
            .arg("-a")
            .arg(source.join("case/journal"))
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let reply: Reply =
            serde_json::from_slice(&fs::read(source.join("exact.json")).unwrap()).unwrap();
        let id = reply.id;
        let mut engine = Engine::load(&path).unwrap();
        let cash = engine.account.execution.book().settled_cash();
        let order = engine.account.execution.orders().get(&id).unwrap();
        let mut receipts: Vec<_> = order.discovery.receipts.values().copied().collect();
        receipts.sort();
        assert_eq!(receipts, [590000, 2000000, 6652174]);
        let mut proof = Proof {
            wvm_match_version: 1,
            binding: engine.account.opening.clob.clone().unwrap(),
            previous_match_seq: order.last_match_seq,
            exact_order: reply,
            open_order_ids: vec![format!("0x{}", hex::encode(order.hash))],
            next_cursor: None,
        };
        assert!(proof.decision(&engine.account).unwrap().is_none());
        proof.open_order_ids.clear();
        proof.next_cursor = Some("more".into());
        assert!(proof.decision(&engine.account).unwrap().is_none());
        proof.next_cursor = None;
        let stats = order.executed();
        let order = engine.account.execution.order_mut(&id).unwrap();
        let receipts = std::mem::take(&mut order.discovery.receipts);
        assert!(proof.decision(&engine.account).unwrap().is_none());
        engine
            .account
            .execution
            .order_mut(&id)
            .unwrap()
            .discovery
            .receipts = receipts;
        assert!(proof.decision(&engine.account).unwrap().is_some());
        assert!(engine
            .account
            .execution
            .orders()
            .get(&id)
            .unwrap()
            .last_match_seq
            .is_some());
        proof.exact_order =
            serde_json::from_slice(&fs::read(source.join("absent.json")).unwrap()).unwrap();
        let prior = proof.previous_match_seq.take();
        assert!(proof.decision(&engine.account).unwrap().is_none());
        proof.previous_match_seq = prior;
        assert!(proof.decision(&engine.account).unwrap().is_some());
        append(&mut engine.writer, 13, &proof).unwrap();
        commit(&mut engine.writer).unwrap();
        proof.apply(&mut engine.account).unwrap();
        assert!(proof.decision(&engine.account).unwrap().is_none());
        drop(engine);
        let restored = Engine::load(&path).unwrap();
        let order = restored.account.execution.orders().get(&id).unwrap();
        assert_eq!(order.executed(), stats);
        assert_eq!(order.matched(), 9_242_174);
        assert_eq!(order.state(), pm_oms::OrderState::Matched);
        assert_eq!(
            order.risk_hold().unwrap(),
            pm_risk::Hold::Cash(pm_types::Micros::new(0))
        );
        assert_eq!(restored.account.execution.book().settled_cash(), cash);
    }
}
