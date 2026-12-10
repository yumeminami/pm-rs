//! Single writer orchestration. One-shot commands close after acting; serve
//! retains ownership. Both recover committed evidence without resubmission.
use crate::{
    balances::{Event as BalanceEvent, Record as BalanceRecord},
    checkpoint,
    discovery::DiscoveryRecord,
    executions::{ExecutionDecision, RawExecution},
    model::{Account, Input, Observation, Opening},
    network::{self, Reply},
    require,
    transport::{self, Transport},
    wire, Error, Result,
};
use pm_journal::{Cancel, LiveBound, Prepared, Target, Writer};
use pm_types::{CancelOrder, PlaceOrder};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
#[cfg(all(unix, feature = "auto-strategy"))]
use std::time::Instant;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[cfg(test)]
const SEGMENT: &str = "seg-00000000000000000001.pmj";

#[path = "authorization_commands.rs"]
mod authorization_commands;
#[cfg(feature = "auto-strategy")]
#[path = "automation_commands.rs"]
mod automation_commands;
#[cfg(feature = "auto-strategy")]
#[path = "automation_service.rs"]
mod automation_service;
#[path = "clob_test.rs"]
mod clob_test;
#[path = "clock_commands.rs"]
mod clock_commands;
#[path = "discovery_batch_commands.rs"]
mod discovery_batch_commands;
#[cfg(feature = "auto-strategy")]
#[path = "history_commands.rs"]
mod history_commands;
#[path = "maintenance.rs"]
mod maintenance;
#[path = "market_commands.rs"]
mod market_commands;
#[path = "market_raw.rs"]
mod market_raw;
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "match_verifier.rs"]
mod match_verifier;
#[path = "redemption_commands.rs"]
mod redemption_commands;
#[cfg(feature = "auto-strategy")]
#[path = "redemption_work_commands.rs"]
mod redemption_work_commands;
#[path = "service.rs"]
mod service;
#[cfg(feature = "market-stream")]
#[path = "stream_service.rs"]
mod stream_service;
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "wvm_transport.rs"]
mod wvm_transport;
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "wvm_wal.rs"]
mod wvm_wal;

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    id: u64,
    action: String,
    reason: String,
}
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "live_checkpoint.rs"]
mod live_checkpoint;
struct Engine {
    #[cfg(all(unix, feature = "auto-strategy"))]
    checkpoint_boundary: bool,
    #[cfg(all(unix, feature = "auto-strategy"))]
    checkpoint_recovery: crate::automation::wvm_plan::Recovery,
    #[cfg(feature = "auto-strategy")]
    history: crate::history::Cache,
    #[cfg(all(unix, feature = "auto-strategy"))]
    btc5_pilot: Option<btc5_pilot::Pilot>,
    #[cfg(all(unix, feature = "auto-strategy"))]
    wvm_transport: Option<wvm_transport::Worker>,
    #[cfg(all(unix, feature = "auto-strategy"))]
    wvm_signer: Option<crate::identity::OrderSigner>,
    #[cfg(all(unix, feature = "auto-strategy"))]
    wvm_wal: Option<wvm_wal::Worker>,
    #[cfg(all(unix, feature = "auto-strategy"))]
    wvm_auditor: Option<crate::automation::wvm_plan::Auditor>,
    #[cfg(all(unix, feature = "auto-strategy"))]
    wvm_user_watermark: Option<pm_feeds::UserOrderWatermark>,
    #[cfg(all(unix, feature = "auto-strategy"))]
    wvm_replan: bool,
    service_active: bool,
    stop: pm_journal::StopFence,
    directory: PathBuf,
    time_lease: Option<pm_venue::TimeLease>,
    writer: Writer,
    account: Account,
    placement_hold: bool,
}
enum PendingEvidence {
    Http(Box<Reply>),
    Execution(RawExecution),
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ReconcileRecord {
    #[cfg(all(unix, feature = "auto-strategy"))]
    LiveCheckpoint(live_checkpoint::Anchor),
    #[cfg(all(unix, feature = "auto-strategy"))]
    LocalWithheld(wvm_transport::Withheld),
    #[cfg(all(unix, feature = "auto-strategy"))]
    VerifiedMatch(Box<match_verifier::Proof>),
    #[cfg(feature = "auto-strategy")]
    History(Box<crate::history::Record>),
    #[cfg(feature = "auto-strategy")]
    Automation(Box<crate::automation::Record>),
    #[cfg(feature = "auto-strategy")]
    WvmPlan(Box<crate::automation::wvm_plan::Plan>),
    #[cfg(feature = "auto-strategy")]
    WvmAudit(crate::automation::wvm_plan::Audit),
    #[cfg(feature = "market-stream")]
    BookFeed(Box<crate::book_feed::Record>),
    Market(Box<crate::markets::Record>),
    Clock(Box<crate::clocks::Record>),
    Authorization(Box<crate::authorizations::Record>),
    Balance(Box<BalanceRecord>),
    Execution(RawExecution),
    Redemption(Box<crate::redemptions::Record>),
    #[cfg(feature = "auto-strategy")]
    RedemptionWork(Box<crate::redemption_work::Record>),
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ControlRecord {
    Runtime(crate::runtime_control::Record),
    Order(Control),
}
pub(crate) fn read_input(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(16_385).read_to_end(&mut bytes)?;
    require(bytes.len() <= 16_384, "input file too large")?;
    Ok(bytes)
}
fn payload<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = b"engine_json=".to_vec();
    bytes.extend(serde_json::to_vec(value)?);
    Ok(bytes)
}
fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(serde_json::from_slice(
        bytes
            .strip_prefix(b"engine_json=")
            .ok_or(Error::Invalid("foreign engine record"))?,
    )?)
}
fn append<T: Serialize>(writer: &mut Writer, kind: u16, value: &T) -> Result<u64> {
    Ok(writer.append(kind, 0, 0, &payload(value)?)?)
}
fn commit(writer: &mut Writer) -> Result<pm_journal::Committed> {
    writer.commit()?.ok_or(Error::Invalid("empty money commit"))
}
fn admit_partial_gtc_matches(_account: &Account) -> bool {
    #[cfg(feature = "auto-strategy")]
    {
        _account.automation.as_ref().is_some_and(|state| {
            state.config.wvm_btc5()
                || state
                    .cycle
                    .as_ref()
                    .and_then(|cycle| cycle.policy.dual_mm_btc5.as_ref())
                    .is_some_and(|policy| policy.admit_partial_gtc_matches)
        })
    }
    #[cfg(not(feature = "auto-strategy"))]
    false
}

fn classify_order_reply(
    account: &Account,
    seq: u64,
    reply: &Reply,
    order: &crate::model::Order,
) -> Observation {
    #[cfg(feature = "auto-strategy")]
    if account.automation.as_ref().is_some_and(|state| {
        state.config.wvm_btc5()
            && state.cycle.as_ref().is_some_and(|cycle| {
                cycle.policy.version
                    >= crate::strategy_runtime::lifecycle::WVM_POST_REJECTION_VERSION
            })
    }) {
        // The persisted policy selects classification for both the live owner
        // and replay. Earlier journals retain their original response decisions.
        if let Some(rejection) = wire::wvm_post_rejection(seq, reply, order) {
            return rejection;
        }
    }
    wire::classify_with_policy(seq, reply, order, admit_partial_gtc_matches(account))
}
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "btc5_event_log.rs"]
mod btc5_event_log;
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "btc5_pilot.rs"]
mod btc5_pilot;
#[cfg(all(unix, feature = "auto-strategy"))]
#[path = "btc5_pilot_start.rs"]
mod btc5_pilot_start;
fn apply_control(account: &mut Account, command: &Control) -> Result<()> {
    require(!command.reason.trim().is_empty(), "missing control reason")?;
    let order = account
        .execution
        .order_mut(&command.id)
        .ok_or(Error::Invalid("unknown intent"))?;
    match command.action.as_str() {
        "bound" => order.transition(pm_oms::OrderEvent::BoundExhausted)?,
        "cancel-unknown" => order.transition(pm_oms::OrderEvent::CancelReplyLost)?,
        "release" => {
            order.transition(pm_oms::OrderEvent::OperatorReleased)?;
            if let Some(r) = order.reservation.take() {
                r.release(pm_risk::ReleaseReason::OperatorCommand)
                    .map_err(|_| Error::Invalid("release"))?;
            }
        }
        _ => return Err(Error::Invalid("unknown control")),
    }
    Ok(())
}

// The history adapter is absent from legacy feature builds. Both branches fold
// through exactly the same account methods and never rebuild a send permit.
macro_rules! fold_order {
    ($account:expr, $cache:expr, $id:expr, $operation:expr) => {{
        #[cfg(feature = "auto-strategy")]
        {
            $cache.with_order($account, $id, $operation)
        }
        #[cfg(not(feature = "auto-strategy"))]
        {
            ($operation)($account)
        }
    }};
}
// Replay resolves exact retired execution identity before invoking the ordinary
// account transaction. Feature-disabled readers keep their original path.
macro_rules! fold_execution {
    ($account:expr, $cache:expr, $raw:expr, $operation:expr) => {{
        #[cfg(feature = "auto-strategy")]
        {
            $cache.with_execution($account, $raw, $operation)
        }
        #[cfg(not(feature = "auto-strategy"))]
        {
            ($operation)($account)
        }
    }};
}

impl Engine {
    fn with_execution<T>(
        &mut self,
        raw: &RawExecution,
        operation: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        #[cfg(feature = "auto-strategy")]
        let lease = self.history.open_execution(&mut self.account, raw)?;
        #[cfg(not(feature = "auto-strategy"))]
        let _ = raw;
        let result = operation(self);
        #[cfg(feature = "auto-strategy")]
        self.history.close_execution(&mut self.account, lease)?;
        result
    }
    fn with_order<T>(
        &mut self,
        id: u64,
        operation: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        #[cfg(feature = "auto-strategy")]
        let lease = self.history.open(&mut self.account, id)?;
        #[cfg(not(feature = "auto-strategy"))]
        let _ = id;
        let result = operation(self);
        #[cfg(feature = "auto-strategy")]
        self.history.close(&mut self.account, lease)?;
        result
    }
    fn initialize(dir: &Path, opening: Opening) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        let account = Account::new(opening.clone())?;
        fs::create_dir_all(dir)?;
        let (mut writer, _) = Writer::open_segmented_live(dir, 1, LiveBound::Fresh)?;
        append(&mut writer, 515, &opening)?;
        commit(&mut writer)?;
        Ok(Self {
            #[cfg(feature = "auto-strategy")]
            history: crate::history::Cache::new(dir),
            #[cfg(all(unix, feature = "auto-strategy"))]
            checkpoint_boundary: true,
            #[cfg(all(unix, feature = "auto-strategy"))]
            checkpoint_recovery: Default::default(),
            #[cfg(all(unix, feature = "auto-strategy"))]
            btc5_pilot: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_transport: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_signer: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_wal: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_auditor: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_user_watermark: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_replan: false,
            service_active: false,
            stop,
            directory: dir.to_owned(),
            time_lease: None,
            writer,
            account,
            placement_hold: false,
        })
    }

    fn load(dir: &Path) -> Result<Self> {
        Self::load_mode(dir, false)
    }
    fn load_mode(dir: &Path, _resimulate: bool) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        let (writer, report) = Writer::open_segmented_live(dir, 1, LiveBound::KnownOnDisk)?;
        let mut reader = pm_journal::FrameReader::new(writer.journal_reader()?);
        let mut account: Option<Account> = None;
        let mut intents: BTreeMap<u64, Input> = BTreeMap::new();
        let mut responses: BTreeMap<u64, Reply> = BTreeMap::new();
        let mut imports: BTreeMap<u64, RawExecution> = BTreeMap::new();
        let mut reserved = None;
        #[cfg(feature = "auto-strategy")]
        let mut history = crate::history::Cache::new(dir);
        #[cfg(feature = "auto-strategy")]
        let mut automation_predecessor = None;
        #[cfg(feature = "auto-strategy")]
        let mut wvm_recovery = crate::automation::wvm_plan::Recovery::default();
        #[cfg(all(unix, feature = "auto-strategy"))]
        if !_resimulate {
            match live_checkpoint::restore(dir, &writer) {
                Ok(Some((restored, cache, audits, tail))) => {
                    account = Some(restored);
                    history = cache;
                    wvm_recovery = audits;
                    reader = tail;
                    eprintln!("live recovery: verified checkpoint, replaying journal tail");
                }
                Ok(None) => (),
                Err(error) => eprintln!("live recovery: {error}, replaying complete journal"),
            }
        }
        #[cfg(feature = "auto-strategy")]
        let mut automation_encodings = crate::automation::DigestCache::default();
        while let Some(frame) = reader.next_record().map_err(|error| match error {
            pm_journal::FrameReadError::Io(kind) => Error::Io(kind.into()),
            _ => Error::Invalid("journal frame"),
        })? {
            // Only adjacent automation records can reuse a checked state hash.
            // Taking before any branch also invalidates it on skipped records.
            #[cfg(feature = "auto-strategy")]
            let predecessor = automation_predecessor.take();
            let p = frame.payload;
            if frame.header.kind == 1024 {
                continue;
            }
            if frame.header.kind == 515 {
                require(account.is_none(), "duplicate opening balance")?;
                account = Some(Account::new(parse(p)?)?);
                continue;
            }
            let a = account
                .as_mut()
                .ok_or(Error::Invalid("missing opening balance"))?;
            match frame.header.kind {
                1 => {
                    let input: Input = parse(p)?;
                    input.intent()?;
                    intents.insert(input.id, input);
                    reserved = None;
                }
                2 => reserved = Some(parse::<u64>(p)?),
                3 => {
                    if a.opening.version >= 4 {
                        let receipt = pm_journal::decode_prepared_receipt(p)?;
                        let id = receipt.intent_id().get();
                        require(reserved == Some(id), "Prepared without reservation")?;
                        let input = intents
                            .remove(&id)
                            .ok_or(Error::Invalid("Prepared without intent"))?;
                        let hash = pm_sign::order_digest(
                            &a.identity.domain(),
                            &wire::order(&input, &a.identity)?,
                        )?;
                        require(
                            receipt.order_hash() == &hash
                                && receipt.expiration().seconds() == input.expiration
                                && receipt.post_only() == input.post_only
                                && receipt.order_type() == input.intent()?.order_type(),
                            "private Prepared differs from intent",
                        )?;
                        a.prepared(input, hash)?;
                        a.execution
                            .order_mut(&id)
                            .ok_or(Error::Invalid("prepared order"))?
                            .prepared_request = Some(pm_venue::RequestBinding::prepared(
                            frame.header.seq,
                            &receipt,
                        ));
                        reserved = None;
                        continue;
                    }
                    let prepared = pm_journal::decode_prepared(p)?;
                    let id = prepared.intent_id().get();
                    require(reserved == Some(id), "Prepared without reservation")?;
                    let input = intents
                        .remove(&id)
                        .ok_or(Error::Invalid("Prepared without intent"))?;
                    wire::verify(&input, &a.identity, &prepared)?;
                    a.prepared(input, *prepared.order_hash())?;
                    reserved = None;
                }
                4 => {
                    let reply: Reply = parse(p)?;
                    fold_order!(a, history, reply.id, |a: &mut Account| {
                        transport::validate_reply(a, &reply)
                    })?;
                    responses.insert(frame.header.seq, reply);
                }
                13 => match parse::<ReconcileRecord>(p)? {
                    #[cfg(all(unix, feature = "auto-strategy"))]
                    ReconcileRecord::VerifiedMatch(proof) => proof.apply(a)?,
                    #[cfg(all(unix, feature = "auto-strategy"))]
                    ReconcileRecord::LiveCheckpoint(anchor) => require(
                        anchor.live_checkpoint_version == 1,
                        "unsupported live checkpoint",
                    )?,
                    #[cfg(all(unix, feature = "auto-strategy"))]
                    ReconcileRecord::LocalWithheld(record) => record.apply(a)?,
                    #[cfg(feature = "auto-strategy")]
                    ReconcileRecord::RedemptionWork(record) => a.apply_redemption_work(&record)?,
                    ReconcileRecord::Redemption(record) => {
                        #[cfg(feature = "auto-strategy")]
                        let cold = history.checked_cold_redemption(a, &record.evidence)?;
                        #[cfg(not(feature = "auto-strategy"))]
                        let cold = false;
                        if cold {
                            // Duplicate imports are not emitted by the owner. Reject
                            // a forged journal decision instead of skipping its check.
                            return Err(Error::Invalid("duplicate retired conversion record"));
                        }
                        a.apply_redemption(&record)?;
                    }
                    #[cfg(feature = "auto-strategy")]
                    ReconcileRecord::History(record) => history.replay(a, &record)?,
                    #[cfg(feature = "auto-strategy")]
                    ReconcileRecord::WvmPlan(record) => {
                        history.check_market_admission(a, &record.event)?;
                        wvm_recovery.plan(a, *record, &mut automation_encodings)?;
                    }
                    #[cfg(feature = "auto-strategy")]
                    ReconcileRecord::WvmAudit(audit) => wvm_recovery.verify(&audit)?,
                    #[cfg(feature = "auto-strategy")]
                    ReconcileRecord::Automation(record) => {
                        history.check_market_admission(a, &record.event)?;
                        automation_predecessor = Some(a.replay_automation(
                            &record,
                            _resimulate,
                            predecessor,
                            &mut automation_encodings,
                        )?);
                    }
                    #[cfg(feature = "market-stream")]
                    ReconcileRecord::BookFeed(record) => a.apply_book_feed(&record)?,
                    ReconcileRecord::Market(record) => {
                        if let crate::markets::Event::Round { observation, .. } = &record.market {
                            let instrument = a.scoped_instrument(record.instrument)?;
                            let binding = &a
                                .instrument(instrument)?
                                .market
                                .as_ref()
                                .ok_or(Error::Invalid("market round without binding"))?
                                .binding;
                            market_raw::verify(dir, binding, observation)?;
                        }
                        a.apply_market(&record)?;
                    }
                    ReconcileRecord::Clock(record) => a.apply_clock(&record)?,
                    ReconcileRecord::Authorization(record) => a.apply_authorizations(&record)?,
                    ReconcileRecord::Balance(record) => a.apply_balances(&record)?,
                    ReconcileRecord::Execution(raw) => {
                        fold_execution!(a, history, &raw, |a: &mut Account| a
                            .plan_execution(frame.header.seq, &raw))?;
                        imports.insert(frame.header.seq, raw);
                    }
                },
                6 => {
                    let record: DiscoveryRecord = parse(p)?;
                    fold_order!(a, history, record.id(), |a: &mut Account| a
                        .apply_discovery(&record))?;
                }
                7 if a.opening.version >= 2 => {
                    let decision: ExecutionDecision = parse(p)?;
                    let raw = imports
                        .remove(&decision.evidence_seq)
                        .ok_or(Error::Invalid("unbound execution decision"))?;
                    fold_execution!(a, history, &raw, |a: &mut Account| {
                        require(
                            decision == a.plan_execution(decision.evidence_seq, &raw)?,
                            "execution decision differs from evidence",
                        )?;
                        a.apply_execution_evidence(&decision, &raw)
                    })?;
                }
                5 | 7 => {
                    let observed: Observation = parse(p)?;
                    let reply = responses
                        .remove(&observed.response_seq)
                        .ok_or(Error::Invalid("duplicate or unbound observation"))?;
                    fold_order!(a, history, reply.id, |a: &mut Account| {
                        let order = a
                            .execution
                            .orders()
                            .get(&reply.id)
                            .ok_or(Error::Invalid("unknown intent"))?;
                        require(
                            observed
                                == classify_order_reply(a, observed.response_seq, &reply, order),
                            "observation differs from evidence",
                        )?;
                        require(
                            (frame.header.kind == 7)
                                == (a.opening.version == 1 && observed.matched > order.matched()),
                            "wrong observation kind",
                        )?;
                        a.observe(&observed)?;
                        #[cfg(all(unix, feature = "auto-strategy"))]
                        match_verifier::remember(a, &reply, &observed, false)?;
                        Ok(())
                    })?;
                }
                8 => {
                    let cancel = pm_journal::decode_cancel(p)?;
                    let Target::OrderHash(hash) = cancel.target() else {
                        return Err(Error::Invalid("cancel target"));
                    };
                    if a.opening.version >= 4 {
                        let expected = format!("{{\"orderID\":\"0x{}\"}}", hex::encode(hash));
                        require(
                            cancel.request() == Some(expected.as_bytes()),
                            "authenticated cancel target/body mismatch",
                        )?;
                    }
                    let order = a
                        .execution
                        .orders_mut()
                        .find(|o| &o.hash == hash)
                        .ok_or(Error::Invalid("cancel without order"))?;
                    order.cancel_request = cancel
                        .request()
                        .map(|b| pm_venue::RequestBinding::new(frame.header.seq, b));
                    order.transition(pm_oms::OrderEvent::CancelCommitted)?;
                }
                9 => match parse(p)? {
                    ControlRecord::Order(control) => {
                        fold_order!(a, history, control.id, |a: &mut Account| apply_control(
                            a, &control
                        ))?
                    }
                    ControlRecord::Runtime(record) => {
                        if record.after.action == crate::runtime_control::Action::CancelAllFinished
                        {
                            require(
                                a.execution.orders().values().all(|o| o.terminal()),
                                "cancel-all finished with active orders",
                            )?;
                        }
                        crate::runtime_control::apply(&mut a.runtime, &record)?;
                        #[cfg(feature = "auto-strategy")]
                        if record.after.action == crate::runtime_control::Action::Start {
                            a.redemption_balances.clear();
                            wvm_recovery = Default::default();
                        }
                    }
                },
                _ => return Err(Error::Invalid("unsupported engine record")),
            }
        }
        drop(reader);
        let mut engine = Self {
            #[cfg(all(unix, feature = "auto-strategy"))]
            checkpoint_boundary: intents.is_empty() && reserved.is_none(),
            #[cfg(all(unix, feature = "auto-strategy"))]
            checkpoint_recovery: wvm_recovery,
            #[cfg(feature = "auto-strategy")]
            history,
            #[cfg(all(unix, feature = "auto-strategy"))]
            btc5_pilot: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_transport: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_signer: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_wal: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_auditor: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_user_watermark: None,
            #[cfg(all(unix, feature = "auto-strategy"))]
            wvm_replan: false,
            service_active: false,
            stop,
            directory: dir.to_owned(),
            time_lease: None,
            writer,
            account: account.ok_or(Error::Invalid("journal was not initialized"))?,
            placement_hold: report.placement_hold.is_some(),
        };
        // A complete response can survive a torn derived record. Finish from the
        // original evidence exactly once, with no external request or new permit.
        let mut pending: Vec<_> = responses
            .into_iter()
            .map(|(seq, reply)| (seq, PendingEvidence::Http(Box::new(reply))))
            .chain(
                imports
                    .into_iter()
                    .map(|(seq, raw)| (seq, PendingEvidence::Execution(raw))),
            )
            .collect();
        pending.sort_by_key(|(seq, _)| *seq);
        for (seq, evidence) in pending {
            match evidence {
                PendingEvidence::Http(reply) => {
                    engine.record_observation(seq, &reply)?;
                }
                PendingEvidence::Execution(raw) => {
                    engine.record_execution(seq, &raw)?;
                }
            }
        }
        let unfinished: Vec<_> = engine
            .account
            .execution
            .orders()
            .values()
            .filter(|o| o.state() == pm_oms::OrderState::CancelInFlight)
            .map(|o| o.input.id)
            .collect();
        for id in unfinished {
            engine.control(Control {
                id,
                action: "cancel-unknown".into(),
                reason: "restarted during cancellation; exact-order lookup required".into(),
            })?;
        }
        Ok(engine)
    }

    fn record_observation(&mut self, seq: u64, reply: &Reply) -> Result<u64> {
        self.with_order(reply.id, |engine| {
            engine.record_observation_resident(seq, reply)
        })
    }
    fn record_observation_resident(&mut self, seq: u64, reply: &Reply) -> Result<u64> {
        let order = self
            .account
            .execution
            .orders()
            .get(&reply.id)
            .ok_or(Error::Invalid("unknown intent"))?;
        let observed = classify_order_reply(&self.account, seq, reply, order);
        let kind = if self.account.opening.version == 1 && observed.matched > order.matched() {
            7
        } else {
            5
        };
        let decision_seq = append(&mut self.writer, kind, &observed)?;
        commit(&mut self.writer)?;
        if kind == 7 {
            checkpoint("after-trade-commit")?;
        }
        checkpoint("after-observation-commit")?;
        self.account.observe(&observed)?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        match_verifier::remember(
            &mut self.account,
            reply,
            &observed,
            self.btc5_pilot
                .as_ref()
                .is_some_and(btc5_pilot::Pilot::live_wvm),
        )?;
        Ok(decision_seq)
    }
    #[cfg(test)]
    fn record_reply(&mut self, reply: Reply) -> Result<()> {
        self.record_reply_seen(
            reply,
            #[cfg(all(unix, feature = "auto-strategy"))]
            None,
        )
    }
    fn record_reply_seen(
        &mut self,
        reply: Reply,
        #[cfg(all(unix, feature = "auto-strategy"))] seen: Option<btc5_event_log::Seen>,
    ) -> Result<()> {
        self.with_order(reply.id, |engine| {
            engine.record_reply_resident(
                reply,
                #[cfg(all(unix, feature = "auto-strategy"))]
                seen,
            )
        })
    }
    fn record_reply_resident(
        &mut self,
        reply: Reply,
        #[cfg(all(unix, feature = "auto-strategy"))] seen: Option<btc5_event_log::Seen>,
    ) -> Result<()> {
        #[cfg(all(unix, feature = "auto-strategy"))]
        let prior = self.btc5_log_order(reply.id);
        transport::validate_reply(&self.account, &reply)?;
        checkpoint("after-http")?;
        let seq = append(&mut self.writer, 4, &reply)?;
        commit(&mut self.writer)?;
        checkpoint("after-response-commit")?;
        let _decision_seq = self.record_observation(seq, &reply)?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        if let Some(seen) = seen {
            self.btc5_log_reply(prior, &reply, seen, seq, _decision_seq);
        }
        Ok(())
    }
    fn record_execution(
        &mut self,
        seq: u64,
        raw: &RawExecution,
    ) -> Result<(ExecutionDecision, u64)> {
        self.with_order(raw.input()?.id, |engine| {
            engine.with_execution(raw, |engine| engine.record_execution_resident(seq, raw))
        })
    }
    fn record_execution_resident(
        &mut self,
        seq: u64,
        raw: &RawExecution,
    ) -> Result<(ExecutionDecision, u64)> {
        let decision = self.account.plan_execution(seq, raw)?;
        let decision_seq = append(&mut self.writer, 7, &decision)?;
        commit(&mut self.writer)?;
        checkpoint("after-trade-commit")?;
        checkpoint("after-execution-commit")?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let previous = self
            .account
            .execution
            .orders()
            .get(&decision.input.id)
            .map(|o| o.executed());
        self.account.apply_execution_evidence(&decision, raw)?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        if self.wvm_auditor.is_some()
            && previous
                != self
                    .account
                    .execution
                    .orders()
                    .get(&decision.input.id)
                    .map(|o| o.executed())
        {
            self.wvm_replan = true;
            if let Some(worker) = &self.wvm_transport {
                worker.recheck(&self.account);
            }
        }
        Ok((decision, decision_seq))
    }
    fn import_execution(&mut self, path: &Path) -> Result<()> {
        let raw = RawExecution::new(read_input(path)?)?;
        self.import_raw_execution(raw)
    }
    fn import_raw_execution(&mut self, raw: RawExecution) -> Result<()> {
        self.with_order(raw.input()?.id, |engine| {
            engine.with_execution(&raw, |engine| engine.import_raw_execution_resident(&raw))
        })
    }
    fn import_raw_execution_resident(&mut self, raw: &RawExecution) -> Result<()> {
        #[cfg(all(unix, feature = "auto-strategy"))]
        let seen = self.btc5_audit_seen(Instant::now(), None);
        let _planned = self.account.plan_execution(0, raw)?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let prior = seen.and_then(|_| self.btc5_log_order(_planned.input.id));
        drop(_planned);
        require(
            payload(raw)?.len() <= 950_000,
            "execution evidence record bound",
        )?;
        checkpoint("before-execution-evidence-commit")?;
        let seq = append(&mut self.writer, 13, raw)?;
        commit(&mut self.writer)?;
        checkpoint("after-execution-evidence-commit")?;
        let (_decision, _decision_seq) = self.record_execution(seq, raw)?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        if let Some(seen) = seen {
            self.btc5_log_fill(prior, &_decision, seen, _decision_seq);
        }
        Ok(())
    }
    fn settle(&mut self, id: u64, tx: &str, config: &Path) -> Result<()> {
        self.with_order(id, |engine| engine.settle_resident(id, tx, config))
    }
    fn settle_batch(
        &mut self,
        id: u64,
        first: &str,
        additional: &[&str],
        config: &Path,
    ) -> Result<()> {
        require(additional.len() < 16, "receipt round bound")?;
        for tx in std::iter::once(first).chain(additional.iter().copied()) {
            self.settle(id, tx, config)?;
        }
        Ok(())
    }
    fn settle_resident(&mut self, id: u64, tx: &str, config: &Path) -> Result<()> {
        require(
            self.account.opening.version >= 2,
            "receipt requires execution accounting",
        )?;
        let order = self
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("unknown receipt order"))?;
        require(!order.unsigned, "unsigned order has no exchange evidence")?;
        require(
            order.receipt_source != Some(false),
            "cannot mix receipt and normalized executions",
        )?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Providers {
            providers: [String; 2],
        }
        let providers: Providers = serde_json::from_slice(&read_input(config)?)?;
        let tx: [u8; 32] = hex::decode(
            tx.strip_prefix("0x")
                .ok_or(Error::Invalid("transaction hash"))?,
        )
        .map_err(|_| Error::Invalid("transaction hash"))?
        .try_into()
        .map_err(|_| Error::Invalid("transaction hash"))?;
        let evidence = pm_venue::fetch_receipt(&providers.providers, tx)?;
        checkpoint("after-receipt-read")?;
        self.apply_receipt(id, evidence)
    }
    fn apply_receipt(&mut self, id: u64, evidence: pm_venue::ReceiptEvidence) -> Result<()> {
        self.with_order(id, |engine| engine.apply_receipt_resident(id, evidence))
    }
    fn apply_receipt_resident(
        &mut self,
        id: u64,
        evidence: pm_venue::ReceiptEvidence,
    ) -> Result<()> {
        let input = self.account.receipt_input(id, &evidence)?;
        let mut raw = RawExecution::new(serde_json::to_vec(&input)?)?;
        raw.receipt = Some(Box::new(evidence));
        self.import_raw_execution(raw)
    }
    fn record_discovery(&mut self, record: DiscoveryRecord) -> Result<()> {
        self.with_order(record.id(), |engine| {
            engine.record_discovery_resident(record)
        })
    }
    fn record_discovery_resident(&mut self, record: DiscoveryRecord) -> Result<()> {
        let id = match &record {
            DiscoveryRecord::Start { id }
            | DiscoveryRecord::Page { id, .. }
            | DiscoveryRecord::Fault { id, .. } => *id,
        };
        let order = self
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("unknown discovery order"))?;
        require(!order.unsigned, "unsigned order has no exchange evidence")?;
        #[cfg(feature = "auto-strategy")]
        if self.account.execution.historical_attached(id) {
            if let DiscoveryRecord::Page { page, .. } = &record {
                let mut discovery = order.discovery.clone();
                // A rejected merge records an alarm without adding work. A
                // valid merge must fit before its authoritative event commits.
                if discovery.merge(page).is_ok() {
                    self.account
                        .history
                        .as_ref()
                        .ok_or(Error::Invalid("history not enabled"))?
                        .check_receipts(id, &discovery)?;
                }
            }
        }
        append(&mut self.writer, 6, &record)?;
        commit(&mut self.writer)?;
        checkpoint("after-discovery-commit")?;
        self.account.apply_discovery(&record)
    }
    fn discovery_fault(&mut self, id: u64, error: Error) -> Result<()> {
        let message = match &error {
            Error::Venue(e) => e.to_string(),
            _ => error.to_string(),
        };
        self.record_discovery(DiscoveryRecord::Fault { id, message })?;
        Err(error)
    }
    fn read_order<T>(
        &mut self,
        id: u64,
        read: impl FnOnce(&crate::model::Order) -> Result<T>,
    ) -> Result<T> {
        self.with_order(id, |engine| {
            read(
                engine
                    .account
                    .execution
                    .orders()
                    .get(&id)
                    .ok_or(Error::Invalid("unknown intent"))?,
            )
        })
    }
    fn sync_trades(&mut self, id: u64, config: &Path, providers: &Path) -> Result<()> {
        let (hash, instrument, side) = self.read_order(id, |order| {
            require(!order.unsigned, "unsigned order has no exchange evidence")?;
            require(
                order.version >= 2 && order.receipt_source != Some(false),
                "discovery requires signed receipt accounting",
            )?;
            Ok((order.hash, order.intent.instrument(), order.intent.side()))
        })?;
        let client = transport::client(config)?;
        let credentials = client.credentials();
        require(
            credentials.address() == self.account.identity.signer,
            "credential signer differs from account",
        )?;
        if self.account.opening.version >= 4 {
            Transport::Authenticated(&client).validate(&self.account.opening)?;
        }
        self.refresh_clock(false)?;
        #[cfg(feature = "auto-strategy")]
        if self.account.history.is_some()
            && self.account.instrument_ids().any(|id| id == instrument)
        {
            self.scan_history(instrument, &client)?;
            return self.settle_discovered(id, providers);
        }
        // A retired asset has no resident scan scope. Keep discovery on this
        // exact cold order; each committed page/receipt uses its closed lease.
        let expected = pm_venue::ExpectedOrder {
            hash,
            owner: credentials.owner(),
            wallet: self.account.identity.maker,
            instrument,
            side,
        };
        self.record_discovery(DiscoveryRecord::Start { id })?;
        let mut cursor = self.read_order(id, |o| {
            o.discovery
                .cursor
                .clone()
                .ok_or(Error::Invalid("discovery start cursor"))
        })?;
        let mut visited = std::collections::BTreeSet::new();
        for _ in 0..16 {
            if !visited.insert(cursor.clone()) {
                return self.discovery_fault(id, Error::Invalid("trade cursor cycle"));
            }
            let timestamp = self.authentication_timestamp()?;
            let page = match pm_venue::fetch_trade_page(
                &client.binding().origin,
                credentials,
                &expected,
                &cursor,
                timestamp,
            ) {
                Ok(page) => page,
                Err(error) => return self.discovery_fault(id, error.into()),
            };
            let next = page.next_cursor.clone();
            self.record_discovery(DiscoveryRecord::Page {
                id,
                page: Box::new(page),
            })?;
            checkpoint("after-discovery-page-commit")?;
            if self.read_order(id, |o| Ok(o.discovery.error.is_some()))? {
                return Err(Error::Invalid("discovery conflict; placements held"));
            }
            match next {
                Some(next) => cursor = next,
                None => break,
            }
        }
        let incomplete = self.read_order(id, |o| Ok(o.discovery.cursor.is_some()))?;
        if incomplete {
            return self.discovery_fault(id, Error::Invalid("trade scan page bound"));
        }
        self.settle_discovered(id, providers)
    }
    fn settle_discovered(&mut self, id: u64, providers: &Path) -> Result<()> {
        let transactions = self.read_order(id, |o| Ok(o.discovery.transactions()))?;
        let overflow = transactions.len() > 16;
        let mut unavailable = None;
        for transaction in transactions.into_iter().take(16) {
            match self.settle(id, &format!("0x{}", hex::encode(transaction)), providers) {
                Ok(()) => {}
                Err(Error::Venue(error)) => {
                    // An unfinalized or missing transaction must not starve
                    // independent confirmed receipts later in this bounded batch.
                    self.record_discovery(DiscoveryRecord::Fault {
                        id,
                        message: error.to_string(),
                    })?;
                    unavailable = Some(Error::Venue(error));
                }
                // Persistence/accounting errors stop the writer immediately.
                Err(error) => return Err(error),
            }
        }
        if let Some(error) = unavailable {
            return Err(error);
        }
        if overflow {
            return self.discovery_fault(id, Error::Invalid("receipt round bound; work retained"));
        }
        Ok(())
    }
    fn place(&mut self, transport: Transport<'_>, input: Input) -> Result<()> {
        self.place_from(transport, input, false)
    }
    fn place_from(
        &mut self,
        transport: Transport<'_>,
        input: Input,
        _automatic: bool,
    ) -> Result<()> {
        self.place_guarded(transport, input, _automatic, None, None, &|| Ok(()))
    }
    fn place_guarded(
        &mut self,
        transport: Transport<'_>,
        input: Input,
        _automatic: bool,
        test: Option<clob_test::ClobTest>,
        _post_gate: Option<pm_venue::PostGate>,
        live_gate: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        #[cfg(all(unix, feature = "auto-strategy"))]
        let placement_started = Instant::now();
        #[cfg(all(unix, feature = "auto-strategy"))]
        let placement_wall_ms = self
            .wvm_wal
            .as_ref()
            .and_then(|_| pm_venue::wall_time_ns().ok())
            .map(|ns| ns / 1_000_000);
        live_gate()?;
        #[cfg(feature = "auto-strategy")]
        {
            require(
                _automatic == self.account.automation.is_some(),
                "managed strategy owns new placements",
            )?;
            if _automatic {
                require(
                    !self.account.is_btc5_pair_leg(input.id),
                    "BTC5 opening requires paired dispatch",
                )?;
                self.automation_send_gate(&input)?;
            }
        }
        self.stop.check()?;
        let instrument = self.account.input_instrument(&input)?;
        require(
            self.account
                .runtime
                .as_ref()
                .is_none_or(|r| self.service_active && !r.paused && !r.cancel_all),
            "managed account requires active resumed service",
        )?;
        transport.validate(&self.account.opening)?;
        if let Some(test) = test {
            self.check_clob_test_scope(transport, &input, instrument, test.cash_cap)?;
        }
        self.tick_order_account()?;
        if test.is_none() {
            #[cfg(all(unix, feature = "auto-strategy"))]
            if _automatic {
                self.automatic_placement_route(transport)?;
            } else {
                transport.placement_gate()?;
            }
            #[cfg(not(all(unix, feature = "auto-strategy")))]
            transport.placement_gate()?;
        }
        self.prepare_order_clock(_automatic)?;
        require(
            self.account.clock.is_none() || self.time_lease.is_some(),
            "clock sample unavailable",
        )?;
        self.refresh_market_for(instrument)?;
        self.check_market_order(&input)?;
        require(
            !self.placement_hold
                && !self.account.alarm
                && !self.account.financial_pending()
                && !self
                    .account
                    .execution
                    .orders()
                    .values()
                    .any(|o| o.state() == pm_oms::OrderState::UnknownHeld),
            "placements held",
        )?;
        let reservation = self.account.reserve(&input)?;
        if let Some(test) = test {
            self.check_clob_test_funds(&input, instrument, &reservation, test.cash_cap)?;
            clob_test::check_empty_venue(transport, self.authentication_timestamp()?)?;
            self.check_runtime_clock()?;
            self.check_market_order(&input)?;
            if !test.submit {
                return Ok(());
            }
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        let signing_start = Instant::now();
        #[cfg(all(unix, feature = "auto-strategy"))]
        let prepared_wire = self
            .wvm_signer
            .as_mut()
            .and_then(|signer| signer.take(&input));
        #[cfg(not(all(unix, feature = "auto-strategy")))]
        let prepared_wire: Option<(Vec<u8>, [u8; 32], [u8; 32])> = None;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let cached_signature = prepared_wire.is_some();
        let (body, hash, sig) = match prepared_wire {
            Some(wire) => wire,
            None => crate::identity::prepare(
                input.clone(),
                self.account.identity,
                self.account.opening.version >= 3,
                (self.account.opening.version >= 4).then(|| transport.owner().to_owned()),
            )?,
        };
        #[cfg(all(unix, feature = "auto-strategy"))]
        let signed_at = Instant::now();
        self.account.unique_hash(&hash)?;
        // Key loading/signing may have taken time. Recheck the explicit funds
        // clock immediately before reserving durably; a stale sample cannot
        // become a Prepared merely because signing began while it was fresh.
        self.tick_order_account()?;
        self.check_order_clock_point(_automatic)?;
        self.check_pilot_order_clock(_automatic)?;
        self.check_market_order(&input)?;
        let current_reservation = self.account.reserve(&input)?;
        if let Some(test) = test {
            self.check_clob_test_funds(&input, instrument, &current_reservation, test.cash_cap)?;
        }
        #[cfg(feature = "auto-strategy")]
        if _automatic {
            self.automation_send_gate(&input)?;
            #[cfg(unix)]
            self.automatic_placement_route(transport)?;
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        if self.wvm_wal.is_some() {
            require(_post_gate.is_some(), "WVM missing final send gate")?;
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        let rechecked_at = Instant::now();
        live_gate()?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let final_gate_at = Instant::now();
        let mut outbox = self.writer.outbox::<PlaceOrder>();
        append(&mut self.writer, 1, &input)?;
        append(&mut self.writer, 2, &input.id)?;
        let (pending, receipt) = if self.account.opening.version >= 4 {
            let prepared = pm_journal::PrivatePrepared::from_submission(
                input.submission()?,
                &reservation,
                body,
                hash,
                sig,
            )?;
            let receipt = prepared.receipt().clone();
            (
                self.writer
                    .append_private_prepared(0, 0, prepared, &reservation)?,
                Some(receipt),
            )
        } else {
            let prepared = Prepared::from_intent(input.intent()?, &reservation, body, hash, sig)?;
            (
                self.writer.append_prepared(0, 0, prepared, &reservation)?,
                None,
            )
        };
        let prepared_seq = pending.seq();
        outbox
            .queue(pending)
            .map_err(|_| Error::Invalid("outbox writer"))?;
        checkpoint("before-prepared-commit")?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        if let Some(worker) = self.wvm_wal.as_mut() {
            let clock = self
                .time_lease
                .clone()
                .ok_or(Error::Invalid("WVM transport clock"))?;
            let meta = self
                .account
                .cycle_metadata(
                    instrument,
                    crate::strategy_runtime::clock::Clock::new(0)?.now()?,
                )?
                .ok_or(Error::Invalid("WVM transport market metadata"))?;
            let intent = input.intent()?;
            let expected = pm_venue::ExpectedSignedOrder {
                post_only: input.post_only,
                buy_budget: intent.budget(),
                order: wire::order(&input, &self.account.identity)?,
                domain: self.account.identity.domain(),
                authorizer: self.account.identity.signer,
                wallet_signer: self.account.identity.wallet_signer,
            };
            let receipt = receipt.ok_or(Error::Invalid("missing WVM prepared receipt"))?;
            worker.submit(
                self.writer.begin_background_commit()?,
                wvm_wal::Placement {
                    gate: _post_gate.ok_or(Error::Invalid("WVM missing final send gate"))?,
                    input,
                    hash,
                    sequence: prepared_seq,
                    receipt,
                    outbox,
                    expected,
                    clock,
                    market: pm_venue::MarketOrder {
                        intent,
                        metadata: meta,
                    },
                    timing: wvm_wal::PreparationTiming {
                        started_ms: placement_wall_ms,
                        first_checks: signing_start - placement_started,
                        sign: signed_at - signing_start,
                        post_sign_to_wal: signed_at.elapsed(),
                        post_sign_checks: rechecked_at - signed_at,
                        final_gate: final_gate_at - rechecked_at,
                    },
                    cached: cached_signature,
                },
            )?;
            return Ok(());
        }
        let committed = commit(&mut self.writer)?;
        self.account.prepared(input.clone(), hash)?;
        self.account
            .execution
            .order_mut(&input.id)
            .ok_or(Error::Invalid("prepared order"))?
            .prepared_request = receipt
            .as_ref()
            .map(|r| pm_venue::RequestBinding::prepared(prepared_seq, r));
        checkpoint("after-prepared-commit")?;
        let mut permits = outbox
            .release(&committed)
            .map_err(|_| Error::Invalid("outbox proof"))?;
        require(permits.len() == 1, "place permit count")?;
        let permit = permits.pop().ok_or(Error::Invalid("missing permit"))?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let seen;
        let reply = match transport {
            Transport::Mock(addr) => {
                let (_, _, _, bytes) = permit.into_request();
                #[cfg(all(unix, feature = "auto-strategy"))]
                let started = Instant::now();
                let reply = network::request_guarded(
                    addr,
                    "POST",
                    "/order",
                    input.id,
                    bytes,
                    Some(&self.stop),
                )?;
                #[cfg(all(unix, feature = "auto-strategy"))]
                {
                    seen = self.btc5_audit_seen(Instant::now(), Some(started));
                }
                reply
            }
            Transport::Authenticated(client) => {
                let expected = pm_venue::ExpectedSignedOrder {
                    post_only: input.post_only,
                    buy_budget: input.intent()?.budget(),
                    order: wire::order(&input, &self.account.identity)?,
                    domain: self.account.identity.domain(),
                    authorizer: self.account.identity.signer,
                    wallet_signer: self.account.identity.wallet_signer,
                };
                let receipt = receipt
                    .as_ref()
                    .ok_or(Error::Invalid("missing private receipt"))?;
                let auth = pm_venue::PostAuthorization {
                    receipt,
                    expected: &expected,
                    stop: &self.stop,
                };
                let metadata = self
                    .account
                    .instrument(instrument)?
                    .market
                    .as_ref()
                    .map(|m| m.meta())
                    .transpose()?;
                #[cfg(feature = "auto-strategy")]
                let metadata = if metadata.is_some() {
                    metadata
                } else {
                    self.account.cycle_metadata(
                        instrument,
                        crate::strategy_runtime::clock::Clock::new(0)?.now()?,
                    )?
                };
                #[cfg(all(unix, feature = "auto-strategy"))]
                let started = Instant::now();
                let result = if let Some(metadata) = metadata {
                    let clock = self
                        .time_lease
                        .as_ref()
                        .ok_or(Error::Invalid("market runtime clock unavailable"))?;
                    client.post_with_market(
                        permit,
                        prepared_seq,
                        auth,
                        clock,
                        pm_venue::MarketOrder {
                            intent: input.intent()?,
                            metadata,
                        },
                    )
                } else if let Some(clock) = &self.time_lease {
                    client.post_with_clock(permit, prepared_seq, auth, clock)
                } else {
                    require(self.account.clock.is_none(), "missing runtime clock lease")?;
                    client.post(permit, prepared_seq, auth, transport::timestamp()?)
                };
                #[cfg(all(unix, feature = "auto-strategy"))]
                {
                    seen = self.btc5_audit_seen(Instant::now(), Some(started));
                }
                self.check_runtime_clock()?;
                let exchange = match result {
                    Ok(exchange) => exchange,
                    Err(error) => {
                        self.stop.check()?;
                        return Err(error.into());
                    }
                };
                transport::reply(input.id, exchange)
            }
        };
        self.record_reply_seen(
            reply,
            #[cfg(all(unix, feature = "auto-strategy"))]
            seen,
        )?;
        self.stop.check().map_err(Error::Stop)
    }
    fn lookup(&mut self, transport: Transport<'_>, id: u64) -> Result<()> {
        self.with_order(id, |engine| engine.lookup_resident(transport, id))
    }
    fn lookup_resident(&mut self, transport: Transport<'_>, id: u64) -> Result<()> {
        transport.validate(&self.account.opening)?;
        let order = self
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("unknown intent"))?;
        if order.unsigned || (order.terminal() && !order.core().risk().needs_reconcile()) {
            return Ok(());
        }
        let timestamp = self.authentication_timestamp()?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let started = Instant::now();
        let reply = transport.get(id, order.hash, timestamp)?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        let seen = self.btc5_audit_seen(Instant::now(), Some(started));
        self.record_reply_seen(
            reply,
            #[cfg(all(unix, feature = "auto-strategy"))]
            seen,
        )
    }
    #[cfg(all(unix, feature = "auto-strategy"))]
    fn poll_wvm_order(&mut self, id: u64) -> Result<()> {
        let Some(order) = self.account.execution.orders().get(&id) else {
            return Err(Error::Invalid("unknown resident WVM order"));
        };
        if order.unsigned || (order.terminal() && !order.core().risk().needs_reconcile()) {
            return Ok(());
        }
        let hash = order.hash;
        let timestamp = self.authentication_timestamp()?;
        self.wvm_transport
            .as_mut()
            .ok_or(Error::Invalid("WVM lookup worker"))?
            .send(id, wvm_transport::Request::Lookup { hash, timestamp })
    }

    fn recover(&mut self, transport: Transport<'_>) -> Result<()> {
        transport.validate(&self.account.opening)?;
        #[cfg(feature = "auto-strategy")]
        {
            let cold: Vec<_> = self
                .account
                .history
                .iter()
                .flat_map(|h| h.reconcile.iter().copied())
                .collect();
            for id in cold {
                self.lookup(transport, id)?;
            }
        }
        let ids: Vec<_> = self
            .account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| !o.unsigned)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            for _ in 0..4 {
                self.lookup(transport, id)?;
                if self.account.execution.orders().get(&id).is_some_and(|o| {
                    !matches!(
                        o.state(),
                        pm_oms::OrderState::Unknown
                            | pm_oms::OrderState::UnknownHeld
                            | pm_oms::OrderState::Ack
                    )
                }) {
                    break;
                }
            }
            if self
                .account
                .execution
                .orders()
                .get(&id)
                .is_some_and(|o| o.state() == pm_oms::OrderState::Unknown)
            {
                self.control(Control {
                    id,
                    action: "bound".into(),
                    reason: "four inconclusive direct queries; risk retained".into(),
                })?;
            }
        }
        Ok(())
    }
    fn cancel(&mut self, transport: Transport<'_>, id: u64) -> Result<()> {
        self.with_order(id, |engine| engine.cancel_resident(transport, id))
    }
    fn cancel_resident(&mut self, transport: Transport<'_>, id: u64) -> Result<()> {
        if self.send_cancel_resident(transport, id)? {
            self.lookup(transport, id)?;
        }
        Ok(())
    }
    fn send_cancel_resident(&mut self, transport: Transport<'_>, id: u64) -> Result<bool> {
        transport.validate(&self.account.opening)?;
        let order = self
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("unknown intent"))?;
        require(
            !order.unsigned,
            "unsigned order requires local strategy cancellation",
        )?;
        if order.terminal() || order.verify_match {
            return Ok(false);
        }
        pm_oms::apply(Some(order.state()), pm_oms::OrderEvent::CancelCommitted)?;
        let body = serde_json::to_vec(
            &serde_json::json!({ "orderID": format!("0x{}", hex::encode(order.hash)) }),
        )?;
        let hash = order.hash;
        let mut request = pm_venue::RequestBinding::new(0, &body);
        let cancel = Cancel::new(Target::OrderHash(hash), Some(body))?;
        let mut outbox = self.writer.outbox::<CancelOrder>();
        let pending = self.writer.append_cancel(0, 0, cancel)?;
        request.seq = pending.seq();
        outbox
            .queue(pending)
            .map_err(|_| Error::Invalid("cancel queue"))?;
        let committed = commit(&mut self.writer)?;
        let order = self
            .account
            .execution
            .order_mut(&id)
            .ok_or(Error::Invalid("unknown intent"))?;
        order.cancel_request = Some(request.clone());
        order.transition(pm_oms::OrderEvent::CancelCommitted)?;
        checkpoint("after-cancel-commit")?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        self.btc5_log_cancel(id, request.seq);
        let mut permits = outbox
            .release(&committed)
            .map_err(|_| Error::Invalid("cancel proof"))?;
        require(permits.len() == 1, "cancel permit count")?;
        let permit = permits
            .pop()
            .ok_or(Error::Invalid("missing cancel permit"))?;
        #[cfg(all(unix, feature = "auto-strategy"))]
        if self.wvm_transport.is_some()
            && !self
                .account
                .runtime
                .as_ref()
                .is_some_and(|state| state.cancel_all)
        {
            let timestamp = self.authentication_timestamp()?;
            self.wvm_transport
                .as_mut()
                .ok_or(Error::Invalid("WVM cancel worker"))?
                .send(
                    id,
                    wvm_transport::Request::Cancel {
                        permit,
                        binding: request,
                        hash,
                        timestamp,
                    },
                )?;
            return Ok(true);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        let started = Instant::now();
        let reply = match transport {
            Transport::Mock(addr) => {
                let (_, _, _, bytes) = permit.into_request();
                network::request(addr, "DELETE", "/order", id, bytes)?
            }
            Transport::Authenticated(client) => transport::reply(
                id,
                client.cancel(permit, &request, hash, self.authentication_timestamp()?)?,
            ),
        };
        #[cfg(all(unix, feature = "auto-strategy"))]
        let seen = self.btc5_audit_seen(Instant::now(), Some(started));
        self.record_reply_seen(
            reply,
            #[cfg(all(unix, feature = "auto-strategy"))]
            seen,
        )?;
        Ok(true)
    }
    fn control(&mut self, control: Control) -> Result<()> {
        self.with_order(control.id, |engine| engine.control_resident(control))
    }
    fn control_resident(&mut self, control: Control) -> Result<()> {
        append(&mut self.writer, 9, &control)?;
        checkpoint("before-control-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-control-commit")?;
        apply_control(&mut self.account, &control)
    }
    fn record_balances(&mut self, event: BalanceEvent) -> Result<()> {
        self.record_balances_for(self.account.primary.id, event)
    }
    fn record_balances_for(
        &mut self,
        instrument: pm_types::InstrumentId,
        event: BalanceEvent,
    ) -> Result<()> {
        let record = self.account.plan_balances_for(instrument, event)?;
        append(&mut self.writer, 13, &record)?;
        commit(&mut self.writer)?;
        checkpoint("after-balance-commit")?;
        self.account.apply_balances(&record)
    }
    fn tick_order_account(&mut self) -> Result<()> {
        #[cfg(feature = "auto-strategy")]
        if self
            .account
            .automation
            .as_ref()
            .is_some_and(|state| state.config.wvm_btc5())
        {
            return self.tick_wvm_account();
        }
        self.tick_balances()?;
        self.tick_authorizations()
    }

    #[cfg(feature = "auto-strategy")]
    fn tick_wvm_account(&mut self) -> Result<()> {
        use crate::authorizations::Event as AuthorizationEvent;
        let at = transport::timestamp()?;
        let mut balances = Vec::new();
        let mut authorizations = Vec::new();
        for id in self.account.instrument_ids() {
            let instrument = self.account.instrument(id)?;
            if instrument
                .balances
                .as_ref()
                .is_some_and(|value| value.state.snapshot().as_of != at)
            {
                balances.push(
                    self.account
                        .plan_balances_for(id, BalanceEvent::Tick { at })?,
                );
            }
            if instrument
                .authorizations
                .as_ref()
                .is_some_and(|value| value.as_of != at)
            {
                authorizations.push(
                    self.account
                        .plan_authorizations_for(id, AuthorizationEvent::Tick { at })?,
                );
            }
        }
        if balances.is_empty() && authorizations.is_empty() {
            return Ok(());
        }
        // A Tick only ages its instrument's snapshot. Commit the independent
        // records together, then publish them in the same order used by replay.
        for record in &balances {
            append(&mut self.writer, 13, record)?;
        }
        for record in &authorizations {
            append(&mut self.writer, 13, record)?;
        }
        commit(&mut self.writer)?;
        for record in &balances {
            self.account.apply_balances(record)?;
        }
        for record in &authorizations {
            self.account.apply_authorizations(record)?;
        }
        Ok(())
    }

    fn tick_balances(&mut self) -> Result<()> {
        let at = transport::timestamp()?;
        let instruments: Vec<_> = self
            .account
            .instrument_ids()
            .filter(|id| {
                self.account.instrument(*id).is_ok_and(|a| {
                    a.balances
                        .as_ref()
                        .is_some_and(|b| b.state.snapshot().as_of != at)
                })
            })
            .collect();
        for instrument in instruments {
            self.record_balances_for(instrument, BalanceEvent::Tick { at })?;
        }
        Ok(())
    }
    fn reconcile_balances(&mut self, path: &Path) -> Result<()> {
        self.reconcile_balances_for(self.account.primary.id, path)
    }
    fn reconcile_balances_for(
        &mut self,
        instrument: pm_types::InstrumentId,
        path: &Path,
    ) -> Result<()> {
        self.account.instrument(instrument)?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Providers {
            providers: [String; 2],
        }
        let providers: Providers = serde_json::from_slice(&read_input(path)?)?;
        let rpc = pm_venue::BalanceRpc::for_positions(
            &providers.providers,
            self.account.identity.positions()?,
        )?;
        if let Some(tracking) = &self.account.instrument(instrument)?.balances {
            require(
                &tracking.binding == rpc.binding(),
                "balance provider configuration changed",
            )?;
        } else {
            self.record_balances_for(
                instrument,
                BalanceEvent::Bind {
                    at: transport::timestamp()?,
                    binding: rpc.binding().clone(),
                },
            )?;
        }
        let start = std::time::Instant::now();
        let evidence = rpc.read(self.account.identity.maker, instrument);
        let elapsed_ms = u64::try_from(start.elapsed().as_millis())
            .map_err(|_| Error::Invalid("balance duration overflow"))?;
        let at = transport::timestamp()?;
        checkpoint("after-balance-read")?;
        self.record_balances_for(
            instrument,
            BalanceEvent::Round {
                at,
                elapsed_ms,
                evidence: Box::new(evidence),
            },
        )
    }
}

pub fn run(args: Vec<String>) -> Result<String> {
    let usage = "init-portfolio DIR CASH_MICROS PORTFOLIO.json IDENTITY.json CLOB.json | init-clob DIR CASH_MICROS TOKEN IDENTITY.json CLOB.json | place-clob DIR CLOB.json INPUT.json | check-clob-test DIR CLOB.json INPUT.json CASH_CAP_MICROS | place-clob-test DIR CLOB.json INPUT.json CASH_CAP_MICROS | recover-clob DIR CLOB.json | cancel-clob DIR CLOB.json ID | check-authorizations DIR PROVIDERS.json | check-clock DIR | check-market DIR SOURCE.json | reconcile-balances DIR PROVIDERS.json | resume-balances DIR APPROVAL_REF | init DIR CASH_MICROS TOKEN | init-account DIR CASH_MICROS TOKEN IDENTITY.json | info DIR | live-checkpoint DIR | journal-info DIR | journal-rotate DIR | place DIR HOST:PORT INPUT.json | recover DIR HOST:PORT | cancel DIR HOST:PORT ID | release DIR ID REASON | execution DIR EVIDENCE.json | settle DIR ID TX_HASH [TX_HASH ...] PROVIDERS.json | settle-and-cancel-clob DIR ID CLOB.json TX_HASH [TX_HASH ...] PROVIDERS.json | redeem-receipt DIR TX_HASH PROVIDERS.json | sync-trades DIR ID CLOB.json PROVIDERS.json";
    let mut args = args.iter().map(String::as_str);
    let command = args.next().ok_or(Error::Invalid(usage))?;
    #[cfg(all(unix, feature = "auto-strategy"))]
    if command == "check-wvm-btc5-access" {
        require(
            args.next().is_none(),
            "check-wvm-btc5-access takes no arguments",
        )?;
        return btc5_pilot_start::check_wvm_access();
    }
    #[cfg(all(unix, feature = "auto-strategy"))]
    if command == "wvm-btc5-shadow-strategy" {
        let path = args
            .next()
            .ok_or(Error::Invalid("WVM shadow strategy path"))?;
        let total_cost_micros = args
            .next()
            .and_then(|amount| amount.parse::<i64>().ok())
            .filter(|amount| *amount > 0)
            .ok_or(Error::Invalid("WVM shadow total cost"))?;
        require(args.next().is_none(), "WVM shadow strategy arguments")?;
        let profile: crate::wvm_strategy::Strategy =
            serde_json::from_slice(&read_input(Path::new(path))?)?;
        let config = crate::strategy_runtime::config::Config {
            paired_version: 1,
            policy: "wvm-btc5-v1".into(),
            parameter_ref: profile.shadow_reference()?,
            cash_micros: total_cost_micros,
            optimistic: false,
            markets: Vec::new(),
            params: profile.execution_params(total_cost_micros),
        };
        config.check_automation()?;
        return Ok(serde_json::to_string(&config)?);
    }
    if matches!(
        command,
        "nex-check" | "nex-prepare" | "nex-order-status" | "open-orders"
    ) {
        return crate::nex_cli::run(command, &args.collect::<Vec<_>>());
    }
    #[cfg(feature = "paper")]
    if command == "paper-binance-input" {
        return crate::binance_cli::run(&args.collect::<Vec<_>>());
    }
    let dir = Path::new(args.next().ok_or(Error::Invalid(usage))?);
    let rest: Vec<_> = args.collect();
    #[cfg(all(unix, feature = "auto-strategy"))]
    if let ("btc5-pilot-prepare", []) = (command, rest.as_slice()) {
        return btc5_pilot_start::prepare(dir);
    }
    #[cfg(all(unix, feature = "auto-strategy"))]
    if let ("wvm-btc5-pilot-prepare", [profile]) = (command, rest.as_slice()) {
        return btc5_pilot_start::prepare_wvm(dir, Path::new(profile));
    }
    #[cfg(all(unix, feature = "paper"))]
    if command == "paper-manager-input" {
        return crate::manager_cli::run(dir, &rest);
    }
    #[cfg(all(unix, feature = "paper"))]
    if command == "btc5-pair-audit" {
        return crate::btc5_pair_audit::run(dir, &rest);
    }
    #[cfg(feature = "paper")]
    if command == "paper-maker-draw" {
        return crate::calibrated_paper::run(dir, &rest);
    }
    #[cfg(feature = "paper")]
    if command == "paper-calibrated-replay" {
        return crate::calibrated_replay::run(dir, &rest);
    }
    #[cfg(feature = "strategy")]
    if command == "strategy-model" {
        return crate::strategy_cli::run(dir, &rest);
    }
    #[cfg(feature = "strategy")]
    if command == "strategy-decision" {
        return crate::strategy_decision_cli::run(dir, &rest);
    }
    #[cfg(feature = "strategy")]
    if command == "strategy-btc5-opening" {
        return crate::btc5_opening_cli::run(dir, &rest);
    }
    #[cfg(feature = "strategy")]
    if command == "paper-signals" {
        return crate::paper_signals_cli::run(dir, &rest);
    }
    #[cfg(all(unix, feature = "paper"))]
    if command == "paper-calibrated-project-okx" {
        return crate::calibrated_replay::store::okx_replay::run(dir, &rest);
    }
    // Check before reading an identity/credential file or opening the writer.
    pm_journal::StopDirectory::for_journal(dir)?
        .fence()?
        .check()?;
    #[cfg(feature = "paper")]
    if command.starts_with("paper-calibrated-") {
        return crate::calibrated_replay::store::run(command, dir, &rest);
    }
    #[cfg(feature = "paired-paper")]
    if command.starts_with("paired-") {
        return crate::paired::run(command, dir, &rest);
    }
    #[cfg(feature = "paper")]
    if command.starts_with("paper-") {
        return crate::paper::run(command, dir, &rest);
    }
    #[cfg(feature = "auto-strategy")]
    if let ("auto-cycle-init", [strategy, sources, identity, clob]) = (command, rest.as_slice()) {
        return automation_service::initialize(
            dir,
            Path::new(strategy),
            Path::new(sources),
            Path::new(identity),
            Path::new(clob),
        );
    }
    if let ("init-portfolio", [cash, assets, identity, config]) = (command, rest.as_slice()) {
        let portfolio = crate::instruments::read(Path::new(assets))?;
        let first = portfolio
            .first()
            .ok_or(Error::Invalid("empty portfolio"))?
            .clone();
        let identity = crate::identity::Identity::from_json(&read_input(Path::new(identity))?)?;
        let client = transport::client(Path::new(config))?;
        require(
            identity.signer == client.credentials().address(),
            "credential signer differs from account",
        )?;
        let engine = Engine::initialize(
            dir,
            Opening {
                portfolio: Some(portfolio),
                version: 6,
                cash: cash.parse().map_err(|_| Error::Invalid("cash"))?,
                token: first.token,
                tick: first.tick,
                identity: Some(identity),
                clob: Some(client.binding().clone()),
            },
        )?;
        return engine.account.summary(false);
    }
    if matches!(command, "init" | "init-account" | "init-clob") {
        let (cash, token, identity) = match (command, rest.as_slice()) {
            ("init", [cash, token]) => (*cash, *token, None),
            ("init-account", [cash, token, path]) | ("init-clob", [cash, token, path, _]) => (
                *cash,
                *token,
                Some(crate::identity::Identity::from_json(&read_input(
                    Path::new(path),
                )?)?),
            ),
            _ => return Err(Error::Invalid(usage)),
        };
        let clob = if let ("init-clob", [_, _, _, config]) = (command, rest.as_slice()) {
            let client = transport::client(Path::new(config))?;
            require(
                identity.is_some_and(|i| i.signer == client.credentials().address()),
                "credential signer differs from account",
            )?;
            Some(client.binding().clone())
        } else {
            None
        };
        let engine = Engine::initialize(
            dir,
            Opening {
                portfolio: None,
                version: if clob.is_some() {
                    if identity.is_some_and(|i| !i.wallet_signer.is_owner()) {
                        5
                    } else {
                        4
                    }
                } else if identity.is_some() {
                    3
                } else {
                    2
                },
                clob,
                cash: cash.parse().map_err(|_| Error::Invalid("cash"))?,
                token: token.into(),
                tick: "0.01".into(),
                identity,
            },
        )?;
        return engine.account.summary(false);
    }
    #[cfg(feature = "auto-strategy")]
    if command == "auto-resimulate" && rest.is_empty() {
        return Engine::load_mode(dir, true)?.account.summary(false);
    }
    let mut engine = Engine::load(dir)?;
    #[cfg(feature = "auto-strategy")]
    if command.starts_with("auto-") {
        return automation_commands::run(&mut engine, command, &rest);
    }
    match (command, rest.as_slice()) {
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("live-checkpoint", []) => {
            live_checkpoint::publish(&mut engine)?;
            return engine.account.summary(engine.placement_hold);
        }
        ("serve", [config]) => {
            return service::serve(engine, Path::new(config), service::Mode::Standard);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("serve-btc5-pilot", [config]) => {
            return service::serve(engine, Path::new(config), service::Mode::Pilot);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("check-btc5-pilot", [config]) => {
            return service::serve(engine, Path::new(config), service::Mode::PilotCheck);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("observe-btc5-pilot", [config]) => {
            return service::serve(engine, Path::new(config), service::Mode::PilotObserve);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("serve-wvm-btc5-pilot", [config]) => {
            return service::serve(engine, Path::new(config), service::Mode::WvmPilot);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("check-wvm-btc5-pilot", [config]) => {
            return service::serve(engine, Path::new(config), service::Mode::WvmPilotCheck);
        }
        #[cfg(all(unix, feature = "auto-strategy"))]
        ("serve-wvm-btc5-shadow", [config, strategy]) => {
            let profile = serde_json::from_slice(&read_input(Path::new(strategy))?)?;
            return service::serve(engine, Path::new(config), service::Mode::WvmShadow(profile));
        }
        #[cfg(feature = "auto-strategy")]
        ("wvm-custody-audit", []) => return Ok(engine.account.wvm_custody_report()?.to_string()),
        ("info", []) => {}
        ("journal-info" | "journal-rotate", []) => {
            if command == "journal-rotate" {
                engine.writer.rotate_segment()?;
            }
            return Ok(serde_json::json!({
                "version": 1,
                "segments": engine.writer.journal_segments(),
                "bytes": engine.writer.journal_bytes()?,
                "placement_hold": engine.placement_hold,
            })
            .to_string());
        }
        ("check-clock", []) => engine.refresh_clock(true)?,
        ("check-market", [config]) => engine.check_market(Path::new(config))?,
        ("check-market", [token, config]) => engine.check_market_for(
            pm_types::InstrumentId::from_decimal_str(token)?,
            Path::new(config),
        )?,
        ("reconcile-balances", [config]) => engine.reconcile_balances(Path::new(config))?,
        ("reconcile-balances", [token, config]) => engine.reconcile_balances_for(
            pm_types::InstrumentId::from_decimal_str(token)?,
            Path::new(config),
        )?,
        ("check-authorizations", [config]) => engine.check_authorizations(Path::new(config))?,
        ("check-authorizations", [token, config]) => engine.check_authorizations_for(
            pm_types::InstrumentId::from_decimal_str(token)?,
            Path::new(config),
        )?,
        ("resume-balances", [token, approval]) => {
            engine.tick_balances()?;
            engine.record_balances_for(
                pm_types::InstrumentId::from_decimal_str(token)?,
                BalanceEvent::Resume {
                    at: transport::timestamp()?,
                    approval: (*approval).into(),
                },
            )?;
        }
        ("resume-balances", [approval]) => {
            engine.tick_balances()?;
            engine.record_balances(BalanceEvent::Resume {
                at: transport::timestamp()?,
                approval: (*approval).into(),
            })?;
        }
        ("place", [addr, input]) => {
            let addr = network::address(addr)?;
            engine.place(
                Transport::Mock(addr),
                serde_json::from_slice(&read_input(Path::new(input))?)?,
            )?;
        }
        ("place-clob", [config, input]) => {
            let client = transport::client(Path::new(config))?;
            engine.place(
                Transport::Authenticated(&client),
                serde_json::from_slice(&read_input(Path::new(input))?)?,
            )?;
        }
        ("place-clob-test" | "check-clob-test", [config, input, cap]) => {
            let client = transport::client(Path::new(config))?;
            engine.place_guarded(
                Transport::Authenticated(&client),
                serde_json::from_slice(&read_input(Path::new(input))?)?,
                false,
                Some(clob_test::ClobTest {
                    cash_cap: cap.parse().map_err(|_| Error::Invalid("test cash cap"))?,
                    submit: command == "place-clob-test",
                }),
                None,
                &|| Ok(()),
            )?;
            if command == "check-clob-test" {
                return Ok(serde_json::to_string(&serde_json::json!({
                    "test_preflight": "checked",
                    "account": serde_json::from_str::<serde_json::Value>(
                        &engine.account.summary(engine.placement_hold)?,
                    )?,
                }))?);
            }
        }
        ("recover-clob", [config]) => {
            let client = transport::client(Path::new(config))?;
            Transport::Authenticated(&client).validate(&engine.account.opening)?;
            engine.refresh_clock(false)?;
            engine.recover(Transport::Authenticated(&client))?;
        }
        ("cancel-clob", [config, id]) => {
            let client = transport::client(Path::new(config))?;
            Transport::Authenticated(&client).validate(&engine.account.opening)?;
            engine.refresh_clock(false)?;
            engine.cancel(
                Transport::Authenticated(&client),
                id.parse().map_err(|_| Error::Invalid("id"))?,
            )?;
        }
        ("execution", [file]) => engine.import_execution(Path::new(file))?,
        ("sync-trades", [id, config, providers]) => engine.sync_trades(
            id.parse().map_err(|_| Error::Invalid("id"))?,
            Path::new(config),
            Path::new(providers),
        )?,
        ("settle", [id, first, additional @ .., config]) => {
            let id = id.parse().map_err(|_| Error::Invalid("id"))?;
            engine.settle_batch(id, first, additional, Path::new(config))?;
        }
        ("settle-and-cancel-clob", [id, clob, first, additional @ .., config]) => {
            require(
                engine
                    .account
                    .runtime
                    .as_ref()
                    .is_some_and(|s| s.paused && s.cancel_all),
                "receipt-and-cancel requires an existing paused cancel-all",
            )?;
            let id = id.parse().map_err(|_| Error::Invalid("id"))?;
            let client = transport::client(Path::new(clob))?;
            let route = Transport::Authenticated(&client);
            route.validate(&engine.account.opening)?;
            engine.settle_batch(id, first, additional, Path::new(config))?;
            engine.refresh_clock(false)?;
            engine.cancel_known(route, id)?;
        }
        ("redeem-receipt", [tx, providers]) => {
            engine.import_redemption(tx, Path::new(providers))?
        }
        ("recover", [addr]) => engine.recover(Transport::Mock(network::address(addr)?))?,
        ("cancel", [addr, id]) => engine.cancel(
            Transport::Mock(network::address(addr)?),
            id.parse().map_err(|_| Error::Invalid("id"))?,
        )?,
        ("release", [id, reason]) => {
            let id = id.parse().map_err(|_| Error::Invalid("id"))?;
            let order = engine
                .account
                .execution
                .orders()
                .get(&id)
                .ok_or(Error::Invalid("unknown intent"))?;
            require(!reason.trim().is_empty(), "missing release reason")?;
            if order.state() != pm_oms::OrderState::Released {
                require(
                    order.state() == pm_oms::OrderState::UnknownHeld,
                    "release requires UnknownHeld",
                )?;
                engine.control(Control {
                    id,
                    action: "release".into(),
                    reason: (*reason).into(),
                })?;
            }
        }
        _ => return Err(Error::Invalid(usage)),
    }
    engine.account.summary(engine.placement_hold)
}
