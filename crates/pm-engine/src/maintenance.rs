//! Fair continuous acquisition. Only this owner commits returned read evidence.
use super::*;
use crate::{
    authorizations::Event as AuthEvent,
    read_worker::{Job, Outcome, PageOrder, Sources, Worker},
};
use pm_types::InstrumentId;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(feature = "auto-strategy")]
#[path = "maintenance_history.rs"]
mod history;
#[path = "maintenance_pages.rs"]
mod pages;
#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    #[serde(default)]
    market_retirement: bool,
    #[serde(default)]
    parallel_authorizations: bool,
    version: u8,
    pub(super) providers: [String; 2],
    balances_ms: u64,
    #[serde(default)]
    balance_confirmation_ms: Option<u64>,
    authorizations_ms: u64,
    discovery_ms: u64,
    receipt_ms: u64,
}
#[derive(Clone, Copy)]
enum Lane {
    #[cfg(feature = "auto-strategy")]
    Redemption,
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
    #[cfg(feature = "auto-strategy")]
    redemption_due: Instant,
    #[cfg(feature = "auto-strategy")]
    auto_scans: BTreeMap<InstrumentId, (u64, Instant)>,
    #[cfg(feature = "auto-strategy")]
    last_redemption: [u8; 32],
    #[cfg(feature = "auto-strategy")]
    redemption_faults: BTreeMap<[u8; 32], (u64, &'static str)>,
    #[cfg(feature = "auto-strategy")]
    asset_scans: BTreeMap<InstrumentId, history::AssetScan>,
    #[cfg(feature = "auto-strategy")]
    last_asset: Option<InstrumentId>,
    worker: Worker,
    authorization_worker: Option<Worker>,
    pending_authorization: Option<(Job, Instant)>,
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
    exclude: Option<InstrumentId>,
) -> Option<InstrumentId> {
    let ready = || {
        due.iter()
            .filter(|(id, at)| **at <= now && Some(**id) != exclude)
            .map(|(id, _)| *id)
    };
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
                && config
                    .balance_confirmation_ms
                    .is_none_or(|ms| (100..=config.balances_ms).contains(&ms))
                && (100..=30_000).contains(&config.discovery_ms),
            "maintenance intervals/version",
        )?;
        #[cfg(feature = "auto-strategy")]
        require(
            !config.market_retirement || engine.account.automation.is_some(),
            "market retirement requires automatic owner",
        )?;
        #[cfg(not(feature = "auto-strategy"))]
        require(
            !config.market_retirement,
            "market retirement requires automatic owner",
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
        #[cfg(feature = "auto-strategy")]
        if engine.account.automation.is_some() {
            if config.market_retirement {
                engine.enable_market_history()?;
            } else {
                engine.enable_history()?;
            }
        }
        let sources = Arc::new(sources);
        let authorization_worker = config
            .parallel_authorizations
            .then(|| Worker::new(Arc::clone(&sources)))
            .transpose()?;
        Ok(Self {
            #[cfg(feature = "auto-strategy")]
            redemption_due: now,
            #[cfg(feature = "auto-strategy")]
            auto_scans: BTreeMap::new(),
            #[cfg(feature = "auto-strategy")]
            last_redemption: [0; 32],
            #[cfg(feature = "auto-strategy")]
            redemption_faults: BTreeMap::new(),
            #[cfg(feature = "auto-strategy")]
            asset_scans: BTreeMap::new(),
            #[cfg(feature = "auto-strategy")]
            last_asset: None,
            worker: Worker::new(sources)?,
            authorization_worker,
            pending_authorization: None,
            config,
            lanes: [
                Lane::Balances,
                Lane::Authorizations,
                Lane::Page,
                Lane::Receipt,
                #[cfg(feature = "auto-strategy")]
                Lane::Redemption,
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
        #[cfg(feature = "auto-strategy")]
        if account.history.is_some() {
            return self.assets_fresh(account);
        }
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
        let view = serde_json::json!({"enabled":true,"active":self.pending.as_ref().map(|(j,_)|j.name()),"authorization_in_flight":self.pending_authorization.is_some(),"last_completed":self.finished,"fault":self.fault,"scan_coverage_fresh":self.fresh(account),"scan_orders":self.scans.len(),"discovery_batch_orders":self.pending.as_ref().map_or(0, |(job,_)| match job { Job::Page { orders,.. } => orders.len(), _ => 0 })});
        #[cfg(feature = "auto-strategy")]
        let view = {
            let mut view = view;
            if let Some(fields) = view.as_object_mut() {
                let faults: Vec<_> = self.redemption_faults.iter().map(|(key, (at, fault))|
                    serde_json::json!({"request_id":hex::encode(key),"at":at,"fault":fault})).collect();
                fields.insert("redemption_faults".into(), serde_json::json!(faults));
            }
            if account.history.is_some() {
                if let Some(fields) = view.as_object_mut() {
                    fields.insert(
                        "scan_assets".into(),
                        serde_json::json!(self.asset_scans.len()),
                    );
                    fields.insert(
                        "retired_orders".into(),
                        serde_json::json!(account.execution.historical_orders()),
                    );
                }
            }
            if account.history.as_ref().is_some_and(|h| h.markets.enabled) {
                if let Some(fields) = view.as_object_mut() {
                    fields.insert(
                        "market_retirement".into(),
                        serde_json::json!({
                            "balance_scopes": self.balances_due.len(),
                            "authorization_scopes": self.authorizations_due.len(),
                            "trade_scopes": self.asset_scans.len(),
                            "resident_instruments": account.instrument_ids().count(),
                        }),
                    );
                }
            }
            view
        };
        view
    }
    fn fault(&mut self, engine: &mut Engine, id: u64, code: &'static str) -> Result<()> {
        self.fault = Some(code);
        engine.record_discovery(DiscoveryRecord::Fault {
            id,
            message: code.into(),
        })
    }
    fn receipt_job(&mut self, engine: &Engine, now: Instant) -> Option<Job> {
        if now < self.receipt_due {
            return None;
        }
        let historical = || {
            #[cfg(feature = "auto-strategy")]
            {
                engine
                    .account
                    .history
                    .iter()
                    .flat_map(|h| h.receipts.iter().copied())
            }
            #[cfg(not(feature = "auto-strategy"))]
            {
                std::iter::empty::<(u64, [u8; 32])>()
            }
        };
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
                .chain(historical())
        };
        let pair = candidates()
            .filter(|p| *p > self.last_receipt)
            .min()
            .or_else(|| candidates().min())?;
        self.last_receipt = pair;
        Some(Job::Receipt {
            id: pair.0,
            transaction: pair.1,
        })
    }
    #[cfg(feature = "auto-strategy")]
    fn auto_redemption_job(&mut self, engine: &Engine, now: Instant) -> Result<Option<Job>> {
        let account = &engine.account;
        if !engine.btc5_pilot.as_ref().is_some_and(|p| p.live_wvm()) {
            return Ok(None);
        }
        let mut candidate = None;
        for token in account.instrument_ids() {
            if account
                .execution
                .book()
                .ledger(token)?
                .settled_shares()
                .micros()
                <= 0
            {
                continue;
            }
            if let Some((_, due)) = self.auto_scans.get(&token) {
                if *due > now {
                    continue;
                }
            }
            // Start at the oldest owned fill. After restart the same indexed range
            // can be read again; only the journal can credit a transaction.
            let first = if let Some((cursor, _)) = self.auto_scans.get(&token) {
                *cursor
            } else {
                let Some(first) = account
                    .execution
                    .book()
                    .trades()
                    .filter(|(_, row)| row.instrument() == token)
                    .filter_map(|(key, _)| account.receipt_anchors.get(key).map(|a| a.height))
                    .min()
                    .or_else(|| account.history.as_ref()?.executions.retained_height())
                else {
                    continue;
                };
                first
            };
            let row = (
                self.auto_scans.get(&token).map(|(_, due)| *due),
                token,
                first,
            );
            if candidate.is_none_or(|old| row < old) {
                candidate = Some(row);
            }
        }
        Ok(candidate.map(|(_, token, first)| Job::AutoRedemption {
            wallet: account.identity.maker,
            token,
            first,
        }))
    }
    fn prepare(&mut self, engine: &mut Engine, lane: Lane, now: Instant) -> Result<Option<Job>> {
        match lane {
            #[cfg(feature = "auto-strategy")]
            Lane::Redemption => {
                if now < self.redemption_due {
                    return Ok(None);
                }
                let candidates = || {
                    engine
                        .account
                        .redemption_work
                        .values()
                        .filter(|w| !engine.account.redemption_complete(w))
                        .filter_map(|w| w.submitted.as_ref().map(|s| (w.key, s.transaction)))
                };
                let pair = candidates()
                    .filter(|(key, _)| *key > self.last_redemption)
                    .min()
                    .or_else(|| candidates().min());
                if pair.is_none() {
                    return self.auto_redemption_job(engine, now);
                }
                Ok(pair.map(|(key, transaction)| {
                    self.last_redemption = key;
                    Job::Redemption { key, transaction }
                }))
            }
            Lane::Balances => {
                let excluded = match &self.pending_authorization {
                    Some((Job::Authorizations { context }, _)) => {
                        Some(InstrumentId::new(context.token)?)
                    }
                    _ => None,
                };
                let Some(token) = next_due(&self.balances_due, self.last_balance, now, excluded)
                else {
                    return Ok(None);
                };
                self.last_balance = Some(token);
                Ok(Some(Job::Balances {
                    maker: engine.account.identity.maker,
                    token,
                }))
            }
            Lane::Authorizations => {
                let excluded = match &self.pending {
                    Some((Job::Balances { token, .. }, _)) => Some(*token),
                    _ => None,
                };
                let Some(instrument) = next_due(
                    &self.authorizations_due,
                    self.last_authorization,
                    now,
                    excluded,
                ) else {
                    return Ok(None);
                };
                self.last_authorization = Some(instrument);
                engine.tick_order_account()?;
                if engine.account.balance_budget_for(instrument)?.is_none()
                    || (self.authorization_worker.is_some()
                        && engine
                            .account
                            .authorization_budget_for(instrument)?
                            .is_some())
                {
                    // A new Begin clears the current authorization. In BTC5,
                    // keep an already qualified proof until it ages or the
                    // balance refresh moves to a different finalized block.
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
            #[cfg(feature = "auto-strategy")]
            (Job::AutoRedemption { token, first, .. }, Outcome::AutoRedemption(result)) => {
                let mut cursor = first;
                match result {
                    Ok((next, None)) => cursor = next,
                    Ok((_, Some(evidence)))
                        if engine.account.checked_redemption(&evidence).is_ok_and(|r| {
                            r.automatic && r.positions.iter().any(|p| p.instrument == token.bytes())
                        }) =>
                    {
                        engine.record_redemption(evidence)?;
                        for due in self
                            .balances_due
                            .values_mut()
                            .chain(self.authorizations_due.values_mut())
                        {
                            *due = now;
                        }
                    }
                    _ => self.fault = Some("auto-redemption-read-or-verification-pending"),
                }
                self.auto_scans.insert(token, (cursor, after(now, 5000)?));
            }
            #[cfg(feature = "auto-strategy")]
            (Job::Redemption { key, transaction }, Outcome::Receipt(result)) => {
                self.redemption_due = after(now, self.config.receipt_ms)?;
                let ready = result.and_then(|evidence| {
                    require(
                        elapsed_ms <= 8_000 && evidence.transaction == transaction,
                        "redemption read deadline or transaction",
                    )?;
                    let decision = engine.account.checked_redemption(&evidence)?;
                    engine.account.requested_redemption(key, &decision)?;
                    Ok(evidence)
                });
                match ready {
                    Ok(evidence) => {
                        // All ordinary evidence/readiness failures were checked above.
                        // A durable write failure here must stop the sole owner.
                        engine.record_redemption(evidence)?;
                        self.redemption_faults.remove(&key);
                        for due in self
                            .balances_due
                            .values_mut()
                            .chain(self.authorizations_due.values_mut())
                        {
                            *due = now;
                        }
                    }
                    Err(_) => {
                        self.redemption_faults
                            .insert(key, (at, "redemption-not-verified-or-account-held"));
                        self.fault = Some("redemption-not-verified-or-account-held");
                    }
                }
            }
            #[cfg(feature = "auto-strategy")]
            (job @ Job::AssetPage { .. }, Outcome::AssetPage(result)) => {
                self.complete_asset(engine, job, result, started)?
            }
            (Job::Balances { token, .. }, Outcome::Balances(evidence)) => {
                engine.record_balances_for(
                    token,
                    BalanceEvent::Round {
                        at,
                        elapsed_ms,
                        evidence: Box::new(evidence),
                    },
                )?;
                let tracking = engine
                    .account
                    .instrument(token)?
                    .balances
                    .as_ref()
                    .ok_or(Error::Invalid("maintenance balance tracking"))?;
                let state = tracking.state.snapshot();
                // A new or recovering scope needs two verified readings. Run
                // the second check promptly without polling healthy balances
                // faster or reopening a latched account pause.
                let interval = match self.config.balance_confirmation_ms {
                    Some(ms) if !state.paused && state.recovering && state.healthy_reads == 1 => ms,
                    _ => self.config.balances_ms,
                };
                self.balances_due.insert(token, after(now, interval)?);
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
            (job @ Job::Page { .. }, Outcome::Page(result)) => {
                self.complete_pages(engine, &job, result, started)?;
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
        if let Some(done) = self
            .authorization_worker
            .as_ref()
            .map(Worker::take)
            .transpose()?
            .flatten()
        {
            let (job, started) = self
                .pending_authorization
                .take()
                .ok_or(Error::Invalid("unsolicited authorization result"))?;
            require(job == done.job, "authorization worker result binding")?;
            self.complete(engine, job, done.outcome, started)?;
        }
        if let Some(done) = self.worker.take()? {
            let (job, started) = self
                .pending
                .take()
                .ok_or(Error::Invalid("unsolicited read result"))?;
            require(job == done.job, "read worker result binding")?;
            checkpoint("after-maintenance-read")?;
            self.complete(engine, job, done.outcome, started)?;
        }
        #[cfg(feature = "auto-strategy")]
        if self.pending.is_none() {
            if self.pending_authorization.is_none() {
                engine.retire_history()?;
            }
            self.balances_due
                .retain(|id, _| engine.account.instrument(*id).is_ok());
            self.authorizations_due
                .retain(|id, _| engine.account.instrument(*id).is_ok());
            self.asset_scans
                .retain(|id, _| engine.account.instrument(*id).is_ok());
            self.redemption_faults.retain(|key, _| {
                engine
                    .account
                    .redemption_work
                    .values()
                    .any(|w| w.key == *key)
            });
        }
        if self.authorization_worker.is_some() && self.pending_authorization.is_none() {
            let now = Instant::now();
            if let Some(job) = self.prepare(engine, Lane::Authorizations, now)? {
                self.authorization_worker
                    .as_ref()
                    .ok_or(Error::Invalid("missing authorization worker"))?
                    .submit(job.clone())?;
                self.pending_authorization = Some((job, now));
            }
        }
        if self.pending.is_some() {
            return Ok(());
        }
        for _ in 0..self.lanes.len() {
            let lane = self
                .lanes
                .pop_front()
                .ok_or(Error::Invalid("maintenance lanes"))?;
            self.lanes.push_back(lane);
            if self.authorization_worker.is_some() && matches!(lane, Lane::Authorizations) {
                continue;
            }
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
