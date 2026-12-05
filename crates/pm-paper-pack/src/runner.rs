//! Own the single apply/journal/publish loop. Use receipt time for cadence and
//! stop the whole pack on unsafe resources or journal failures. Rejected:
//! separate replay and serve accounting paths.
use crate::{
    config::Config,
    guard::{Guard, Probes},
    invalid,
    journal::{Body, Error as JournalError, Fact, HeartbeatKind, Journal, SessionKind},
    registry::{self, Registry},
    summary::{self, stream, Evidence, Process},
};
use pm_strategy::{
    strategies, Account, Asset, Event, FeeSchedule, Pack, Registration, ShadowFlags, StrategyId,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::Path,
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

struct Cards<'a> {
    config: &'a Config,
    installed: BTreeMap<StrategyId, String>,
    active: BTreeMap<StrategyId, Option<Registration>>,
    runtime: &'static str,
}

impl<'a> Cards<'a> {
    fn pack(config: &'a Config, runtime: &'static str) -> io::Result<(Self, Pack)> {
        let mut installed = BTreeMap::new();
        let mut entries = Vec::new();
        for entry in config.strategies.iter().filter(|entry| entry.enabled) {
            let fallback =
                strategies::by_id(&entry.id).ok_or_else(|| invalid("unknown strategy"))?;
            let id = fallback.id();
            let card = registry::read_card(&config.cards_dir, id.0)
                .ok()
                .and_then(|card| {
                    registry::build(id.0, &card).ok()?;
                    Some(card)
                });
            if let Some(card) = &card {
                installed.insert(id, registry::card_hash(card));
            }
            let risk =
                (!fallback.spec().control && card.is_some()).then_some(pm_strategy::RiskCard {
                    dd_throttle_ppm: 120_000,
                    throttle_size_multiplier_ppm: 500_000,
                    dd_stop_ppm: 250_000,
                });
            let mut account = Account::new(id, config.b0_micros, config.latency_ms, risk)
                .ok_or_else(|| invalid("invalid account configuration"))?;
            account.runtime_sha = Some(runtime);
            for (asset, rate_ppm) in [
                (Asset::Btc, config.fee_rate_ppm.btc),
                (Asset::Eth, config.fee_rate_ppm.eth),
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
            entries.push((move || fresh(id, card.as_ref()), account));
        }
        let s = &config.shadows;
        let flags = ShadowFlags {
            l500: s.l500,
            l2000: s.l2000,
            depth50: s.depth50,
            maker_optimistic: s.maker_optimistic,
            maker_queue150: s.maker_queue150,
            maker_l2000: s.maker_l2000,
        };
        let pack = Pack::with_shadows(entries, flags, 128)
            .ok_or_else(|| invalid("invalid account roster"))?;
        Ok((
            Self {
                config,
                installed,
                active: BTreeMap::new(),
                runtime,
            },
            pack,
        ))
    }

    fn refresh(
        &mut self,
        pack: &mut Pack,
        at: u64,
        journal: &mut Journal,
    ) -> Result<(), JournalError> {
        let registry = Registry::read(&self.config.registry_path).ok();
        for &id in self.installed.keys() {
            let registration = registry.as_ref().and_then(|registry| {
                let card = registry::read_card(&self.config.cards_dir, id.0).ok()?;
                let registration = registry.verify(id.0, &card, self.runtime)?;
                (self.installed.get(&id)? == &registry::hex(&registration.card_hash))
                    .then_some(registration)
            });
            self.active.insert(id, registration);
        }
        for (_, account) in pack.accounts() {
            let id = account.id();
            if self
                .active
                .get(&id)
                .copied()
                .flatten()
                .is_none_or(|r| r.registered_at_ms > at)
            {
                journal.write(
                    &stream(id.0, account.variant),
                    at,
                    Body::Record {
                        id: id.0.into(),
                        variant: account.variant.into(),
                        window: None,
                        kind: pm_strategy::account::RecordKind::RegistryRefuse.into(),
                        decision_hash: None,
                    },
                )?;
            }
        }
        self.activate(pack, at);
        Ok(())
    }

    fn activate(&self, pack: &mut Pack, at: u64) {
        for (&id, &registration) in &self.active {
            pack.set_registration(id, registration.filter(|r| r.registered_at_ms <= at));
        }
    }
}

fn fresh(id: StrategyId, card: Option<&Value>) -> Box<dyn pm_strategy::Strategy> {
    card.and_then(|card| registry::build(id.0, card).ok())
        .or_else(|| strategies::by_id(id.0))
        // Pack construction checks the ID before this closure is created.
        .unwrap_or_else(|| Box::new(strategies::s002::S002))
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
    let (cards, pack) = Cards::pack(config, options.runtime)?;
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
        journal: Journal::new(state, b.journal_cap_bytes, b.segment_bytes),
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
    if run.journal.exhausted() {
        return run.finish(Exit::Stopped, "journal_cap");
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
        self.journal.recover(|key, fact| {
            if let Body::Record { id, variant, .. } = &fact.body {
                if !strategies::IDS.contains(&id.as_str()) || stream(id, (*variant).into()) != key {
                    return Err(invalid("record in wrong journal stream"));
                }
                if let Some(account) = accounts.get_mut(key) {
                    let record = fact
                        .record(account.id())?
                        .ok_or_else(|| invalid("record missing"))?;
                    account
                        .recover(&record)
                        .map_err(|_| invalid("cannot fold journal record"))?;
                }
                self.evidence.fact(key, &fact);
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
        })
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
        for (_, account) in self.pack.accounts() {
            self.journal.write(
                &stream(account.id().0, account.variant),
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
        self.cards.refresh(&mut self.pack, at, &mut self.journal)?;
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
        self.journal.write(&key, at, body.clone())?;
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
            self.cards.refresh(&mut self.pack, at, &mut self.journal)?;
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
        )
    }

    fn journal_stop(&mut self, error: JournalError) -> io::Result<Exit> {
        match error {
            JournalError::Cap => {
                self.journal.close()?;
                let (_, fresh) = Cards::pack(self.cards.config, self.options.runtime)?;
                self.pack = fresh;
                self.evidence.clear_samples();
                let b = &self.cards.config.budgets;
                self.journal = Journal::new(self.state, b.journal_cap_bytes, b.segment_bytes);
                self.recover()?;
                self.cards.activate(&mut self.pack, self.process.at_ms);
                self.finish(Exit::Stopped, "journal_cap")
            }
            JournalError::Io(error) => {
                eprintln!("journal or summary I/O: {error}");
                if let Err(error) = self.journal.close() {
                    eprintln!("journal shutdown: {error}");
                }
                self.process.stop_reason = Some("journal_error");
                if let Err(error) = self.publish() {
                    eprintln!("final summary: {error}");
                }
                Ok(Exit::Stopped)
            }
        }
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
