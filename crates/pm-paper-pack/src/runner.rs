//! Own the single apply/journal/publish loop. Use receipt time for cadence and
//! quarantine strategy-local failures and stop on shared failures. Rejected:
//! separate replay and serve accounting paths.
use crate::{
    cards,
    config::Config,
    guard::{Guard, Probes},
    invalid,
    journal::{Body, Corruption, Error as JournalError, Fact, HeartbeatKind, Journal, SessionKind},
    registry::{self, Registry},
    summary::{self, stream, Evidence, Process},
};
use pm_strategy::{
    strategies, Account, Asset, Event, FeeSchedule, Pack, Registration, ShadowFlags, StrategyId,
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    Clean,
    BadInput,
    Stopped,
}

impl Exit {
    pub fn code(self) -> u8 {
        match self {
            Self::Clean => 0,
            Self::BadInput => 2,
            Self::Stopped => 3,
        }
    }
}

pub struct Options {
    pub probes: Probes,
    pub runtime: &'static str,
    pub mode: &'static str,
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapCause {
    Disconnect,
    BookMismatch,
}

#[derive(Clone)]
pub struct Observation {
    pub event: Event,
    pub gap_cause: Option<GapCause>,
    pub(crate) live: Option<crate::summary::LiveObservation>,
}

impl From<Event> for Observation {
    fn from(event: Event) -> Self {
        Self {
            event,
            gap_cause: None,
            live: None,
        }
    }
}

impl Observation {
    pub fn at_ms(&self) -> u64 {
        self.event.at_ms()
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Quarantine {
    pub id: &'static str,
    pub reason: &'static str,
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub detail: String,
}

impl Quarantine {
    pub(crate) fn location(&self) -> String {
        self.line.map_or_else(
            || self.path.display().to_string(),
            |line| format!("{}:{line}", self.path.display()),
        )
    }
}

struct Cards<'a> {
    config: &'a Config,
    active: BTreeMap<StrategyId, Registration>,
    quarantined: BTreeMap<StrategyId, Quarantine>,
    runtime: &'static str,
}

impl<'a> Cards<'a> {
    fn new(config: &'a Config, runtime: &'static str) -> Self {
        Self {
            config,
            active: BTreeMap::new(),
            quarantined: BTreeMap::new(),
            runtime,
        }
    }

    fn quarantine(&mut self, id: StrategyId, reason: &'static str, failure: Corruption) {
        self.active.remove(&id);
        self.quarantined.entry(id).or_insert_with(|| {
            let row = Quarantine {
                id: id.0,
                reason,
                path: failure.path,
                line: failure.line,
                detail: failure.error.to_string(),
            };
            eprintln!(
                "quarantined {} {} at {}: {}",
                id.0,
                reason,
                row.location(),
                row.detail
            );
            row
        });
    }

    fn verified_card(
        &self,
        id: StrategyId,
        registry: &Registry,
    ) -> Result<(serde_json::Value, Registration), (&'static str, io::Error)> {
        let path = registry::card_path(&self.config.cards_dir, id.0);
        let card = registry::load_card(&path).map_err(|error| {
            let reason = if error.kind() == io::ErrorKind::NotFound {
                "card_missing"
            } else {
                "card_invalid"
            };
            (reason, error)
        })?;
        let control = registry::validate_shape(id.0, &card).map_err(|e| ("card_invalid", e))?;
        cards::validate_risk(id.0, &card, control).map_err(|e| ("risk_invalid", e))?;
        let registration = registry
            .verify_validated(id.0, &card, self.runtime)
            .ok_or_else(|| {
                (
                    "registry_mismatch",
                    invalid("card hash or runtime does not match its registry entry"),
                )
            })?;
        Ok((card, registration))
    }

    fn pack(&mut self) -> io::Result<Pack> {
        let registry = Registry::read(&self.config.registry_path)?;
        let mut entries = Vec::new();
        for &name in strategies::IDS {
            let id = StrategyId(name);
            if self.quarantined.contains_key(&id)
                || !self
                    .config
                    .strategies
                    .iter()
                    .any(|entry| entry.enabled && entry.id == name)
            {
                continue;
            }
            match self.entry(id, &registry) {
                Ok((card, account, registration)) => {
                    self.active.insert(id, registration);
                    entries.push((move || registry::build(id.0, &card).ok(), account));
                }
                Err((reason, error)) => self.quarantine_card(id, reason, error),
            }
        }
        let s = &self.config.shadows;
        let flags = ShadowFlags {
            l500: s.l500,
            l2000: s.l2000,
            depth50: s.depth50,
            maker_optimistic: s.maker_optimistic,
            maker_queue150: s.maker_queue150,
            maker_l2000: s.maker_l2000,
        };
        Pack::try_with_shadows(entries, flags, 128).ok_or_else(|| invalid("invalid account roster"))
    }

    fn entry(
        &self,
        id: StrategyId,
        registry: &Registry,
    ) -> Result<(serde_json::Value, Account, Registration), (&'static str, io::Error)> {
        let (card, registration) = self.verified_card(id, registry)?;
        registry::build(id.0, &card).map_err(|e| ("card_invalid", e))?;
        let risk = cards::risk(&card).map_err(|e| ("risk_invalid", e))?;
        let mut account = Account::new(
            id,
            self.config.b0_micros,
            self.config.latency_ms,
            Some(risk),
        )
        .ok_or_else(|| ("risk_invalid", invalid("invalid account configuration")))?;
        account.runtime_sha = Some(self.runtime);
        for (asset, rate_ppm) in [
            (Asset::Btc, self.config.fee_rate_ppm.btc),
            (Asset::Eth, self.config.fee_rate_ppm.eth),
        ] {
            for horizon in [300, 900] {
                account.expect_fee(
                    asset,
                    horizon,
                    FeeSchedule {
                        rate_ppm,
                        exponent: 1,
                        taker_only: true,
                    },
                );
            }
        }
        Ok((card, account, registration))
    }

    fn quarantine_card(&mut self, id: StrategyId, reason: &'static str, error: io::Error) {
        self.quarantine(
            id,
            reason,
            Corruption::new(
                &registry::card_path(&self.config.cards_dir, id.0),
                None,
                error,
            ),
        );
    }

    fn refresh(&mut self, pack: &mut Pack, at: u64) -> io::Result<()> {
        let registry = Registry::read(&self.config.registry_path)?;
        let active: Vec<_> = self
            .active
            .iter()
            .map(|(&id, &registration)| (id, registration))
            .collect();
        for (id, prior) in active {
            let result = self
                .verified_card(id, &registry)
                .and_then(|(_, registration)| {
                    if prior.card_hash == registration.card_hash {
                        Ok(registration)
                    } else {
                        Err((
                            "registry_mismatch",
                            invalid("registered card changed during this run"),
                        ))
                    }
                });
            match result {
                Ok(registration) => {
                    self.active.insert(id, registration);
                }
                Err((reason, error)) => {
                    self.quarantine_card(id, reason, error);
                    pack.remove_strategy(id);
                }
            }
        }
        self.activate(pack, at);
        Ok(())
    }

    fn activate(&self, pack: &mut Pack, at: u64) {
        for (&id, &registration) in &self.active {
            pack.set_registration(id, Some(registration).filter(|r| r.registered_at_ms <= at));
        }
    }
}

struct Run<'a> {
    cards: Cards<'a>,
    pack: Pack,
    evidence: Evidence,
    guard: Guard,
    process: Process,
    journal: Journal,
    state: &'a Path,
    options: Options,
    summary_at: u64,
    sync_at: u64,
    verify_hour: u64,
}

pub fn run<T: Into<Observation>>(
    config: &Config,
    digest: &str,
    state: &Path,
    events: impl IntoIterator<Item = io::Result<T>>,
    options: Options,
) -> io::Result<Exit> {
    run_with_start(config, digest, state, events, options, |_| Ok(()))
}

pub(crate) fn run_with_start<T: Into<Observation>>(
    config: &Config,
    digest: &str,
    state: &Path,
    events: impl IntoIterator<Item = io::Result<T>>,
    options: Options,
    start_feeds: impl FnOnce(&Pack) -> io::Result<()>,
) -> io::Result<Exit> {
    let mut events = events
        .into_iter()
        .map(|result| result.map(Into::into))
        .peekable();
    let start = match events.peek() {
        Some(Ok(event)) => event.at_ms(),
        Some(Err(_)) => {
            events.next().transpose()?;
            0
        }
        None => 0,
    };
    fs::create_dir_all(state)?;
    let lock = File::open(state)?;
    lock.try_lock().map_err(io::Error::other)?;
    let mut cards = Cards::new(config, options.runtime);
    let pack = cards.pack()?;
    let b = &config.budgets;
    let mut run = Run {
        cards,
        pack,
        evidence: Evidence::default(),
        guard: Guard::default(),
        process: Process {
            started_at_ms: start,
            at_ms: start,
            stop_reason: None,
            mode: options.mode,
            runtime: options.runtime,
        },
        journal: Journal::new(
            state,
            b.account_journal_cap_bytes,
            b.heartbeat_cap_bytes,
            b.segment_bytes,
        ),
        state,
        options,
        summary_at: start,
        sync_at: start,
        verify_hour: start / 3_600_000,
    };
    let stopped = run.guard.check(start, state, b, run.options.probes);
    run.recover()?;
    if let Some(reason) = stopped {
        return run.finish(Exit::Stopped, reason);
    }
    if state.join("STOP").try_exists()? {
        return run.finish(Exit::Clean, "stop_file");
    }
    if start < run.journal.latest_ms && events.peek().is_some() {
        return Err(invalid("input precedes durable journal time"));
    }
    run.process.at_ms = start.max(run.journal.latest_ms);
    if let Err(error) = run.start(digest) {
        return run.journal_stop(error);
    }
    start_feeds(&run.pack)?;
    for event in events {
        let event = match event {
            Ok(event) => event,
            Err(error) => {
                eprintln!("{error}");
                return run.finish(Exit::BadInput, "bad_event");
            }
        };
        run.process.at_ms = event.at_ms();
        match state.join("STOP").try_exists() {
            Ok(true) => return run.finish(Exit::Clean, "stop_file"),
            Ok(false) => {}
            Err(error) => return run.journal_stop(JournalError::Io(error)),
        }
        if let Some(reason) = run.guard.check(event.at_ms(), state, b, run.options.probes) {
            return run.finish(Exit::Stopped, reason);
        }
        if let Err(error) = run.apply(event) {
            return run.journal_stop(error);
        }
    }
    run.finish(Exit::Clean, "eof")
}

impl Run<'_> {
    fn recover(&mut self) -> io::Result<()> {
        let accounts: BTreeMap<_, _> = self
            .pack
            .accounts_mut()
            .map(|a| (stream(a.id().0, a.variant), a))
            .collect();
        let mut accounts = accounts;
        let mut failures = Vec::new();
        self.journal.recover(
            |key, fact| {
                if let Body::Record { id, variant, .. } = &fact.body {
                    let id = strategies::IDS
                        .iter()
                        .copied()
                        .find(|known| known == id)
                        .ok_or_else(|| invalid("unknown journal strategy"))?;
                    if stream(id, (*variant).into()) != key {
                        return Err(invalid("record in wrong journal stream"));
                    }
                    let record = fact
                        .record(StrategyId(id))?
                        .ok_or_else(|| invalid("record missing"))?;
                    if let Some(account) = accounts.get_mut(key) {
                        account
                            .recover(&record)
                            .map_err(|_| invalid("cannot fold journal record"))?;
                        self.evidence.fact(key, &fact);
                    }
                } else {
                    match fact.body {
                        Body::Heartbeat { evidence, .. } if key == "heartbeat" => {
                            self.evidence.recover_heartbeat(evidence)?;
                        }
                        Body::Session { .. } if key != "heartbeat" => {}
                        _ => return Err(invalid("record in wrong journal stream")),
                    }
                }
                Ok(())
            },
            |id, error| failures.push((id, error)),
        )?;
        for (id, error) in failures {
            if self.configured(id) {
                self.cards.quarantine(id, "journal_corrupt", error);
                self.pack.remove_strategy(id);
            }
        }
        let accounts = self.account_keys();
        for (id, _, key) in accounts {
            if !self.cards.quarantined.contains_key(&id)
                && (self.cap_marker(id).try_exists()? || self.journal.account_exhausted(&key))
            {
                self.quarantine_at_cap(id, &key);
            }
        }
        for &id in self.cards.quarantined.keys() {
            self.evidence.discard_strategy(id);
        }
        Ok(())
    }

    fn configured(&self, id: StrategyId) -> bool {
        self.cards
            .config
            .strategies
            .iter()
            .any(|entry| entry.enabled && entry.id == id.0)
    }

    fn account_keys(&self) -> Vec<(StrategyId, pm_strategy::AccountVariant, String)> {
        self.pack
            .accounts()
            .map(|(_, account)| {
                (
                    account.id(),
                    account.variant,
                    stream(account.id().0, account.variant),
                )
            })
            .collect()
    }

    fn cap_marker(&self, id: StrategyId) -> PathBuf {
        self.state.join(format!("journal-cap-{}", id.0))
    }

    fn quarantine_at_cap(&mut self, id: StrategyId, key: &str) {
        let path = self.state.join(key);
        self.cards.quarantine(
            id,
            "journal_cap",
            Corruption::new(&path, None, invalid("account journal budget reached")),
        );
        self.pack.remove_strategy(id);
        self.evidence.discard_strategy(id);
    }

    fn write_account(
        &mut self,
        id: StrategyId,
        key: &str,
        at: u64,
        body: Body,
    ) -> io::Result<bool> {
        if self.cards.quarantined.contains_key(&id) {
            return Ok(false);
        }
        match self.journal.write(key, at, body) {
            Ok(()) if !self.journal.account_exhausted(key) => Ok(true),
            Ok(()) | Err(JournalError::AccountCap) => {
                self.journal.sync()?;
                File::create(self.cap_marker(id))?.sync_all()?;
                File::open(self.state)?.sync_all()?;
                self.quarantine_at_cap(id, key);
                Ok(false)
            }
            Err(JournalError::Io(error)) => Err(error),
        }
    }

    fn start(&mut self, digest: &str) -> Result<(), JournalError> {
        let at = self.process.at_ms;
        let recovered = self.journal.has_history();
        let run_id = if let Some(prior) = self.journal.last_run_id {
            at.max(
                prior
                    .checked_add(1)
                    .ok_or_else(|| invalid("run id overflow"))?,
            )
        } else {
            at
        };
        for (id, _, key) in self.account_keys() {
            self.write_account(
                id,
                &key,
                at,
                Body::Session {
                    kind: SessionKind::Session,
                    run_id,
                    version: env!("CARGO_PKG_VERSION").into(),
                    config_digest: digest.into(),
                },
            )?;
        }
        if recovered {
            let restart: Vec<_> = self
                .pack
                .accounts_mut()
                .map(|account| account.restart(at))
                .collect();
            for record in restart {
                self.write_record(record)?;
            }
        }
        self.cards.activate(&mut self.pack, at);
        for (id, variant, key) in self.account_keys() {
            if self
                .cards
                .active
                .get(&id)
                .is_some_and(|registration| registration.registered_at_ms > at)
            {
                self.write_account(
                    id,
                    &key,
                    at,
                    Body::Record {
                        id: id.0.into(),
                        variant: variant.into(),
                        window: None,
                        kind: pm_strategy::account::RecordKind::RegistryRefuse.into(),
                        decision_hash: None,
                    },
                )?;
            }
        }
        self.journal.sync()?;
        Ok(())
    }

    fn write_record(&mut self, record: pm_strategy::Record) -> Result<(), JournalError> {
        let key = stream(record.strategy_id.0, record.variant);
        let at = record.at_ms;
        let body = Body::Record {
            id: record.strategy_id.0.into(),
            variant: record.variant.into(),
            window: record.window.map(Into::into),
            kind: record.kind.into(),
            decision_hash: None,
        };
        if !self.write_account(record.strategy_id, &key, at, body.clone())? {
            return Ok(());
        }
        self.evidence.fact(
            &key,
            &Fact {
                seq: 0,
                at_ms: at,
                body,
            },
        );
        Ok(())
    }

    fn apply(&mut self, observation: Observation) -> Result<(), JournalError> {
        let Observation {
            event,
            gap_cause,
            live,
        } = observation;
        if self.options.mode == "live" {
            self.evidence
                .observe_live(&event, gap_cause, live, self.pack.market());
        }
        let at = event.at_ms();
        let hour = at / 3_600_000;
        if hour != self.verify_hour {
            self.cards.refresh(&mut self.pack, at)?;
            for &id in self.cards.quarantined.keys() {
                self.evidence.discard_strategy(id);
            }
            self.verify_hour = hour;
        }
        self.cards.activate(&mut self.pack, at);
        for (_, record) in self.pack.apply(event.clone()) {
            if self.options.mode == "live" {
                self.evidence.observe_live_record(&record);
            }
            self.write_record(record)?;
        }
        self.evidence.event(&event, gap_cause, &self.pack);
        let second = at / 1000;
        if matches!(event, Event::Tick { .. })
            && self
                .journal
                .last_heartbeat_s
                .is_none_or(|last| second > last)
        {
            self.journal.write(
                "heartbeat",
                at,
                Body::Heartbeat {
                    kind: HeartbeatKind::Heartbeat,
                    evidence: self.evidence.capture_heartbeat(self.pack.market()),
                },
            )?;
            self.journal.last_heartbeat_s = Some(second);
        }
        let budgets = &self.cards.config.budgets;
        if at.saturating_sub(self.sync_at) >= budgets.journal_fsync_ms.min(1000) {
            self.journal.sync()?;
            self.sync_at = at;
        }
        if at.saturating_sub(self.summary_at) >= budgets.summary_ms {
            self.journal.sync()?;
            self.publish()?;
            self.summary_at = at;
        }
        Ok(())
    }

    fn publish(&self) -> io::Result<()> {
        summary::publish(
            self.state,
            &self.pack,
            &self.evidence,
            &self.process,
            &self.guard,
            self.journal.closed().collect(),
            &self.cards.quarantined,
        )
    }

    fn journal_stop(&mut self, error: JournalError) -> io::Result<Exit> {
        eprintln!("journal or summary I/O: {error:?}");
        if let Err(error) = self.journal.close() {
            eprintln!("journal shutdown: {error}");
        }
        self.process.stop_reason = Some("journal_error");
        if let Err(error) = self.publish() {
            eprintln!("final summary: {error}");
        }
        Ok(Exit::Stopped)
    }

    fn finish(&mut self, exit: Exit, reason: &'static str) -> io::Result<Exit> {
        if let Err(error) = self.journal.close() {
            return self.journal_stop(JournalError::Io(error));
        }
        self.process.stop_reason = Some(reason);
        if let Err(error) = self.publish() {
            eprintln!("final summary: {error}");
            return Ok(Exit::Stopped);
        }
        Ok(exit)
    }
}
