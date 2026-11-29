//! Fair continuous acquisition. Only this owner commits returned read evidence.
use super::*;
use crate::{
    authorizations::Event as AuthEvent,
    read_worker::{Job, Outcome, Sources, Worker},
};
use pm_types::InstrumentId;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    version: u8,
    providers: [String; 2],
    balances_ms: u64,
    authorizations_ms: u64,
    discovery_ms: u64,
    receipt_ms: u64,
}
#[derive(Clone, Copy)]
enum Lane {
    Balances,
    Authorizations,
    Page,
    Receipt,
}
struct Scan {
    due: Instant,
    completed: Option<Instant>,
    from_head: bool,
    visited: BTreeSet<String>,
}
pub(super) struct Maintenance {
    worker: Worker,
    config: Config,
    lanes: VecDeque<Lane>,
    pending: Option<(Job, Instant)>,
    balances_due: BTreeMap<InstrumentId, Instant>,
    authorizations_due: BTreeMap<InstrumentId, Instant>,
    last_balance: Option<InstrumentId>,
    last_authorization: Option<InstrumentId>,
    receipt_due: Instant,
    last_page: u64,
    last_receipt: (u64, [u8; 32]),
    scans: BTreeMap<u64, Scan>,
    finished: BTreeMap<&'static str, u64>,
    fault: Option<&'static str>,
}
fn after(now: Instant, ms: u64) -> Result<Instant> {
    now.checked_add(Duration::from_millis(ms))
        .ok_or(Error::Invalid("maintenance deadline"))
}
fn next_due(
    due: &BTreeMap<InstrumentId, Instant>,
    last: Option<InstrumentId>,
    now: Instant,
) -> Option<InstrumentId> {
    let ready = || due.iter().filter(|(_, at)| **at <= now).map(|(id, _)| *id);
    ready()
        .find(|id| last.is_none_or(|last| *id > last))
        .or_else(|| ready().next())
}
impl Maintenance {
    pub(super) fn new(
        engine: &mut Engine,
        client: Arc<pm_venue::ClobClient>,
        config: Config,
    ) -> Result<Self> {
        require(
            config.version == 1
                && [
                    config.balances_ms,
                    config.authorizations_ms,
                    config.receipt_ms,
                ]
                .iter()
                .all(|ms| (100..=60_000).contains(ms))
                && (100..=30_000).contains(&config.discovery_ms),
            "maintenance intervals/version",
        )?;
        require(
            engine.account.opening.version >= 4
                && engine
                    .account
                    .execution
                    .orders()
                    .values()
                    .all(|o| o.receipt_source != Some(false)),
            "maintenance requires authenticated receipt accounting",
        )?;
        Transport::Authenticated(&client).validate(&engine.account.opening)?;
        let sources = Sources {
            balances: pm_venue::BalanceRpc::for_positions(
                &config.providers,
                engine.account.identity.positions()?,
            )?,
            authorizations: pm_venue::AuthorizationRpc::for_positions(
                &config.providers,
                engine.account.identity.wallet_signer,
                engine.account.identity.positions()?,
            )?,
            client,
            providers: config.providers.clone(),
        };
        let instruments: Vec<_> = engine.account.instrument_ids().collect();
        for instrument in &instruments {
            let asset = engine.account.instrument(*instrument)?;
            require(
                asset
                    .balances
                    .as_ref()
                    .is_none_or(|b| &b.binding == sources.balances.binding()),
                "maintenance balance providers differ",
            )?;
            require(
                asset
                    .authorizations
                    .as_ref()
                    .is_none_or(|a| &a.binding == sources.authorizations.binding()),
                "maintenance authorization providers differ",
            )?;
        }
        for instrument in &instruments {
            if engine.account.instrument(*instrument)?.balances.is_none() {
                engine.record_balances_for(
                    *instrument,
                    BalanceEvent::Bind {
                        at: transport::timestamp()?,
                        binding: sources.balances.binding().clone(),
                    },
                )?;
            }
            if engine
                .account
                .instrument(*instrument)?
                .authorizations
                .is_none()
            {
                engine.record_authorizations_for(
                    *instrument,
                    AuthEvent::Bind {
                        at: transport::timestamp()?,
                        binding: sources.authorizations.binding().clone(),
                    },
                )?;
            }
        }
        let now = Instant::now();
        Ok(Self {
            worker: Worker::new(sources)?,
            config,
            lanes: [
                Lane::Balances,
                Lane::Authorizations,
                Lane::Page,
                Lane::Receipt,
            ]
            .into(),
            pending: None,
            balances_due: instruments.iter().map(|id| (*id, now)).collect(),
            authorizations_due: instruments.iter().map(|id| (*id, now)).collect(),
            last_balance: None,
            last_authorization: None,
            receipt_due: now,
            last_page: 0,
            last_receipt: (0, [0; 32]),
            scans: BTreeMap::new(),
            finished: BTreeMap::new(),
            fault: None,
        })
    }
    pub(super) fn fresh(&self, account: &Account) -> bool {
        account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| !o.unsigned)
            .all(|(id, _)| {
                self.scans
                    .get(id)
                    .and_then(|s| s.completed)
                    .is_some_and(|t| t.elapsed() <= Duration::from_secs(30))
            })
    }
    pub(super) fn view(&self, account: &Account) -> serde_json::Value {
        serde_json::json!({"enabled":true,"active":self.pending.as_ref().map(|(j,_)|j.name()),"last_completed":self.finished,"fault":self.fault,"scan_coverage_fresh":self.fresh(account)})
    }
    fn fault(&mut self, engine: &mut Engine, id: u64, code: &'static str) -> Result<()> {
        self.fault = Some(code);
        engine.record_discovery(DiscoveryRecord::Fault {
            id,
            message: code.into(),
        })
    }
    fn page_job(&mut self, engine: &mut Engine, now: Instant) -> Result<Option<Job>> {
        for (id, _) in engine
            .account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| !o.unsigned)
        {
            self.scans.entry(*id).or_insert(Scan {
                due: now,
                completed: None,
                from_head: false,
                visited: BTreeSet::new(),
            });
        }
        let eligible = |(id, scan): &(&u64, &Scan)| **id > self.last_page && scan.due <= now;
        let id = self
            .scans
            .iter()
            .find(eligible)
            .or_else(|| self.scans.iter().find(|(_, s)| s.due <= now))
            .map(|(id, _)| *id);
        let Some(id) = id else {
            return Ok(None);
        };
        self.last_page = id;
        let start = engine
            .account
            .execution
            .orders()
            .get(&id)
            .is_some_and(|o| !o.discovery.started || o.discovery.cursor.is_none());
        if start {
            engine.record_discovery(DiscoveryRecord::Start { id })?;
        }
        let order = engine
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("maintenance discovery order"))?;
        let cursor = order
            .discovery
            .cursor
            .clone()
            .ok_or(Error::Invalid("maintenance cursor"))?;
        let scan = self
            .scans
            .get_mut(&id)
            .ok_or(Error::Invalid("maintenance scan"))?;
        if scan.visited.is_empty() {
            scan.from_head = cursor == "MA==";
        }
        if scan.visited.len() >= 16 || !scan.visited.insert(cursor.clone()) {
            scan.visited.clear();
            scan.completed = None;
            scan.from_head = false;
            scan.due = after(now, self.config.discovery_ms)?;
            self.fault(engine, id, "trade-scan-cycle-or-page-bound")?;
            return Ok(None);
        }
        Ok(Some(Job::Page {
            id,
            hash: order.hash,
            wallet: engine.account.identity.maker,
            token: order.intent.instrument(),
            side: order.intent.side(),
            cursor,
            timestamp: engine.authentication_timestamp()?,
        }))
    }
    fn receipt_job(&mut self, engine: &Engine, now: Instant) -> Option<Job> {
        if now < self.receipt_due {
            return None;
        }
        let candidates = || {
            engine
                .account
                .execution
                .orders()
                .iter()
                .filter(|(_, o)| !o.unsigned)
                .flat_map(|(id, o)| {
                    o.discovery
                        .transactions()
                        .into_iter()
                        .map(move |tx| (*id, tx))
                })
        };
        let pair = candidates()
            .find(|p| *p > self.last_receipt)
            .or_else(|| candidates().next())?;
        self.last_receipt = pair;
        Some(Job::Receipt {
            id: pair.0,
            transaction: pair.1,
        })
    }
    fn prepare(&mut self, engine: &mut Engine, lane: Lane, now: Instant) -> Result<Option<Job>> {
        match lane {
            Lane::Balances => {
                let Some(token) = next_due(&self.balances_due, self.last_balance, now) else {
                    return Ok(None);
                };
                self.last_balance = Some(token);
                Ok(Some(Job::Balances {
                    maker: engine.account.identity.maker,
                    token,
                }))
            }
            Lane::Authorizations => {
                let Some(instrument) =
                    next_due(&self.authorizations_due, self.last_authorization, now)
                else {
                    return Ok(None);
                };
                self.last_authorization = Some(instrument);
                engine.tick_balances()?;
                engine.tick_authorizations()?;
                if engine.account.balance_budget_for(instrument)?.is_none() {
                    self.authorizations_due
                        .insert(instrument, after(now, self.config.authorizations_ms)?);
                    return Ok(None);
                }
                let context = engine.account.authorization_context_for(instrument)?;
                engine.record_authorizations_for(
                    instrument,
                    AuthEvent::Begin {
                        at: transport::timestamp()?,
                        context,
                    },
                )?;
                checkpoint("after-authorization-begin")?;
                Ok(Some(Job::Authorizations { context }))
            }
            Lane::Page => self.page_job(engine, now),
            Lane::Receipt => Ok(self.receipt_job(engine, now)),
        }
    }
    fn complete(
        &mut self,
        engine: &mut Engine,
        job: Job,
        outcome: Outcome,
        started: Instant,
    ) -> Result<()> {
        let now = Instant::now();
        let elapsed_ms = u64::try_from(started.elapsed().as_millis())
            .map_err(|_| Error::Invalid("maintenance age"))?;
        let at = transport::timestamp()?;
        self.finished.insert(job.name(), at);
        self.fault = None;
        match (job, outcome) {
            (Job::Balances { token, .. }, Outcome::Balances(evidence)) => {
                engine.record_balances_for(
                    token,
                    BalanceEvent::Round {
                        at,
                        elapsed_ms,
                        evidence: Box::new(evidence),
                    },
                )?;
                self.balances_due
                    .insert(token, after(now, self.config.balances_ms)?);
                if engine.account.authorization_budget_for(token)?.is_none() {
                    self.authorizations_due.insert(token, now);
                }
            }
            (Job::Authorizations { context }, Outcome::Authorizations(result)) => {
                let instrument = InstrumentId::new(context.token)?;
                match result {
                    Ok(evidence) => engine.record_authorizations_for(
                        instrument,
                        AuthEvent::Round {
                            at,
                            elapsed_ms,
                            evidence: Box::new(evidence),
                        },
                    )?,
                    Err(_) => {
                        engine.record_authorizations_for(
                            instrument,
                            AuthEvent::Unavailable {
                                at,
                                generation: context.generation,
                            },
                        )?;
                        self.fault = Some("challenge-unavailable");
                    }
                }
                self.authorizations_due
                    .insert(instrument, after(now, self.config.authorizations_ms)?);
            }
            (Job::Page { id, .. }, Outcome::Page(result)) => {
                let accepted = match result {
                    Ok(page) if elapsed_ms <= 3_000 => {
                        engine.record_discovery(DiscoveryRecord::Page {
                            id,
                            page: Box::new(page),
                        })?;
                        checkpoint("after-discovery-page-commit")?;
                        engine
                            .account
                            .execution
                            .orders()
                            .get(&id)
                            .is_some_and(|o| o.discovery.error.is_none())
                    }
                    _ => {
                        self.fault(engine, id, "trade-page-unavailable")?;
                        false
                    }
                };
                let end = engine
                    .account
                    .execution
                    .orders()
                    .get(&id)
                    .is_some_and(|o| o.discovery.cursor.is_none());
                let scan = self
                    .scans
                    .get_mut(&id)
                    .ok_or(Error::Invalid("maintenance scan result"))?;
                if accepted && end {
                    // An inherited tail cannot refresh this process's coverage.
                    scan.completed = scan.from_head.then_some(now);
                }
                if !accepted {
                    scan.completed = None;
                }
                if !accepted || end {
                    scan.visited.clear();
                    scan.due = if accepted && end && !scan.from_head {
                        now
                    } else {
                        after(now, self.config.discovery_ms)?
                    };
                    scan.from_head = false;
                } else {
                    scan.due = now;
                }
            }
            (Job::Receipt { id, .. }, Outcome::Receipt(result)) => {
                self.receipt_due = after(now, self.config.receipt_ms)?;
                let result = match result {
                    Ok(evidence) if elapsed_ms <= 8_000 => engine.apply_receipt(id, evidence),
                    _ => {
                        self.fault(engine, id, "receipt-unavailable")?;
                        return Ok(());
                    }
                };
                match result {
                    Ok(()) => {
                        for due in self.balances_due.values_mut() {
                            *due = now;
                        }
                    }
                    Err(Error::Venue(_)) => self.fault(engine, id, "receipt-not-verified")?,
                    Err(error) => return Err(error),
                }
            }
            _ => return Err(Error::Invalid("read worker result kind")),
        }
        Ok(())
    }
    fn enroll(&mut self, engine: &mut Engine) -> Result<()> {
        let ids = engine
            .account
            .instrument_ids()
            .filter(|id| !self.balances_due.contains_key(id))
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(());
        }
        let primary = engine.account.instrument(engine.account.primary.id)?;
        let balances = primary
            .balances
            .as_ref()
            .ok_or(Error::Invalid("maintenance primary balances"))?
            .binding
            .clone();
        let authorizations = primary
            .authorizations
            .as_ref()
            .ok_or(Error::Invalid("maintenance primary authorizations"))?
            .binding
            .clone();
        for id in ids {
            let asset = engine.account.instrument(id)?;
            require(
                asset
                    .balances
                    .as_ref()
                    .is_none_or(|b| b.binding == balances)
                    && asset
                        .authorizations
                        .as_ref()
                        .is_none_or(|a| a.binding == authorizations),
                "maintenance admission providers differ",
            )?;
            if engine.account.instrument(id)?.balances.is_none() {
                engine.record_balances_for(
                    id,
                    BalanceEvent::Bind {
                        at: transport::timestamp()?,
                        binding: balances.clone(),
                    },
                )?;
            }
            if engine.account.instrument(id)?.authorizations.is_none() {
                engine.record_authorizations_for(
                    id,
                    AuthEvent::Bind {
                        at: transport::timestamp()?,
                        binding: authorizations.clone(),
                    },
                )?;
            }
            let now = Instant::now();
            self.balances_due.insert(id, now);
            self.authorizations_due.insert(id, now);
        }
        Ok(())
    }
    pub(super) fn advance(&mut self, engine: &mut Engine) -> Result<()> {
        self.enroll(engine)?;
        if let Some(done) = self.worker.take()? {
            let (job, started) = self
                .pending
                .take()
                .ok_or(Error::Invalid("unsolicited read result"))?;
            require(job == done.job, "read worker result binding")?;
            checkpoint("after-maintenance-read")?;
            self.complete(engine, job, done.outcome, started)?;
        }
        if self.pending.is_some() {
            return Ok(());
        }
        for _ in 0..4 {
            let lane = self
                .lanes
                .pop_front()
                .ok_or(Error::Invalid("maintenance lanes"))?;
            self.lanes.push_back(lane);
            let now = Instant::now();
            if let Some(job) = self.prepare(engine, lane, now)? {
                self.worker.submit(job.clone())?;
                self.pending = Some((job, now));
                break;
            }
        }
        Ok(())
    }
}
