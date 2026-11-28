//! Bounded PMJ1 owner. Decisions and fills become visible only after durable commit.
use super::{
    config::{Config, Leg},
    decisions::Decisions,
    state::{Event, Row, State},
};
use crate::{require, Error, Result};
use pm_journal::{LiveBound, SegmentedWriter};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Read, path::Path};
const INPUT_CACHE: usize = 4096;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub paired_event: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement: Option<super::retention::Retirement>,
    pub input: Event,
    pub decisions: Decisions,
    pub executions: Vec<Row>,
    pub after: [u8; 32],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    version: u8,
    events: Vec<Event>,
}
fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(serde_json::from_slice(
        bytes
            .strip_prefix(b"paired_json=")
            .ok_or(Error::Invalid("foreign paired record"))?,
    )?)
}
fn payload<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = b"paired_json=".to_vec();
    bytes.extend(serde_json::to_vec(value)?);
    require(bytes.len() <= 950_000, "paired record bound")?;
    Ok(bytes)
}
fn hash<T: Serialize>(value: &T) -> Result<[u8; 32]> {
    Ok(pm_codec::sha256(&serde_json::to_vec(value)?))
}
pub(super) fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(super::add(limit, 1)?)
        .read_to_end(&mut bytes)?;
    require(
        u64::try_from(bytes.len()).is_ok_and(|n| n <= limit),
        "paired file bound",
    )?;
    Ok(bytes)
}
fn commit(writer: &mut SegmentedWriter, kind: u16, bytes: &[u8]) -> Result<()> {
    writer.commit(kind, 0, 0, bytes)?;
    Ok(())
}
fn remember(seen: &mut BTreeMap<u64, [u8; 32]>, sequence: u64, fingerprint: [u8; 32]) {
    seen.insert(sequence, fingerprint);
    if seen.len() > INPUT_CACHE {
        seen.pop_first();
    }
}
impl State {
    fn execution_changes(&self, previous: &[Row]) -> Vec<Row> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(i, row)| previous.get(*i) != Some(*row))
            .map(|(_, row)| row.clone())
            .collect()
    }
    fn balances(&self) -> Result<serde_json::Value> {
        let mut inventories = Vec::new();
        for m in &self.config.markets {
            for leg in [Leg::Up, Leg::Down] {
                let l = self.ledger.ledger(m.token(leg)?)?;
                inventories.push(
                    serde_json::json!({"market":m.id,"leg":leg,"exposure":l.inventory()?.micros(),
                "available":l.available_shares()?.micros(),"settled":l.settled_shares().micros()}),
                );
            }
        }
        Ok(
            serde_json::json!({"exposure_cash":self.ledger.cash()?.micros(),"available_cash":self.free_cash()?,
            "settled_cash":self.ledger.settled_cash().micros(),"reserved_cash":self.holds()?,
            "cash_fees":self.ledger.cash_fees().micros(),"inventories":inventories}),
        )
    }
    pub fn digest(&self) -> Result<[u8; 32]> {
        let mut venues = Vec::new();
        for ((market, up), v) in &self.venues {
            venues.push(serde_json::json!({"market":market,"up":up,"taken":v.taken,"at":v.depth.timestamp_ms(),
                "bids":v.depth.bids().map(|(p,q)|(p.pips(),q.micros())).collect::<Vec<_>>(),
                "asks":v.depth.asks().map(|(p,q)|(p.pips(),q.micros())).collect::<Vec<_>>(),
                "matcher":hex::encode(super::sim(v.matcher.state_bytes())?)}));
        }
        let mut value = serde_json::json!({"schema":"paired-state-1","config":self.config,"now":self.now,"sequence":self.sequence,
            "paused":self.paused,"next_id":self.next_id,"references":self.references,"venues":venues,"orders":self.orders,
            "executions":self.rows,"valuations":self.valuations,"balances":self.balances()?});
        if let Some(sources) = &self.sources {
            let ticks: Vec<_> = self
                .venues
                .iter()
                .map(|((market, up), v)| (*market, *up, v.tick_pips))
                .collect();
            let object = value
                .as_object_mut()
                .ok_or(Error::Invalid("paired state object"))?;
            object.insert("sources".into(), sources.view()?);
            object.insert("ticks".into(), serde_json::to_value(ticks)?);
        }
        if let Some(cycle) = &self.cycle {
            value
                .as_object_mut()
                .ok_or(Error::Invalid("paired state object"))?
                .insert("lifecycle".into(), serde_json::to_value(cycle)?);
        }
        if let Some(retention) = &self.retention {
            value
                .as_object_mut()
                .ok_or(Error::Invalid("paired state object"))?
                .insert("order_retention".into(), serde_json::to_value(retention)?);
        }
        hash(&value)
    }
    pub fn plan(&self, event: Event) -> Result<(Self, Record)> {
        let mut next = self.clone();
        next.ingest(&event)?;
        let retirement = next.retirement();
        if let Some(r) = &retirement {
            next.retire(r)?;
        }
        let decisions = next.decide()?;
        let r = Record {
            paired_event: if retirement.is_some() { 2 } else { 1 },
            retirement,
            input: event,
            decisions,
            executions: next.execution_changes(&self.rows),
            after: next.digest()?,
        };
        Ok((next, r))
    }
    pub fn replay(&mut self, r: &Record, resim: bool) -> Result<()> {
        require(
            matches!(
                (r.paired_event, r.retirement.is_some()),
                (1, false) | (2, true)
            ),
            "paired event schema",
        )?;
        let previous = self.rows.clone();
        self.ingest(&r.input)?;
        if let Some(retirement) = &r.retirement {
            if resim {
                require(
                    self.retirement().as_ref() == Some(retirement),
                    "paired resimulation retirement mismatch",
                )?;
            }
            self.retire(retirement)?;
        }
        if resim {
            require(
                self.decide()? == r.decisions,
                "paired resimulation decision mismatch",
            )?;
        } else {
            self.apply_decisions(&r.decisions)?;
        }
        require(
            self.execution_changes(&previous) == r.executions,
            "paired execution evidence mismatch",
        )?;
        require(self.digest()? == r.after, "paired state mismatch")
    }
}
pub struct Owner {
    writer: SegmentedWriter,
    pub state: State,
    stop: pm_journal::StopFence,
    seen: BTreeMap<u64, [u8; 32]>,
    latest: Option<Decisions>,
}
impl Owner {
    #[cfg(feature = "paired-stream")]
    pub(super) fn check_stop(&self) -> Result<()> {
        Ok(self.stop.check()?)
    }
    #[cfg(feature = "paired-stream")]
    pub(super) fn input(&mut self, at_ms: u64, input: super::state::Input) -> Result<()> {
        self.apply(Event {
            sequence: super::add(self.state.sequence, 1)?,
            at_ms,
            input,
        })
    }
    pub fn init(dir: &Path, config: Config) -> Result<Self> {
        let state = State::new(config)?;
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        stop.check()?;
        let bytes = payload(&state.config)?;
        fs::create_dir_all(dir)?;
        let (mut writer, _) = SegmentedWriter::open(dir, 1, LiveBound::Fresh)?;
        commit(&mut writer, 515, &bytes)?;
        Ok(Self {
            writer,
            state,
            stop,
            seen: BTreeMap::new(),
            latest: None,
        })
    }
    pub fn load(dir: &Path, resim: bool) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        stop.check()?;
        let (writer, report) = SegmentedWriter::open(dir, 1, LiveBound::KnownOnDisk)?;
        require(
            report.placement_hold.is_none(),
            "paired journal recovery review required",
        )?;
        let mut state: Option<State> = None;
        let mut seen = BTreeMap::new();
        let mut latest = None;
        for index in 0..writer.segment_count() {
            let bytes = writer.read_segment(index)?;
            let mut tail = bytes.as_slice();
            while !tail.is_empty() {
                let frame = pm_codec::decode_at(tail, 0)
                    .map_err(|_| Error::Invalid("paired journal frame"))?;
                tail = tail
                    .get(frame.total_len()..)
                    .ok_or(Error::Invalid("paired journal length"))?;
                match frame.header.kind {
                    1024 => {}
                    515 => {
                        require(state.is_none(), "paired duplicate opening")?;
                        state = Some(State::new(parse(frame.payload)?)?);
                    }
                    13 => {
                        let r: Record = parse(frame.payload)?;
                        state
                            .as_mut()
                            .ok_or(Error::Invalid("paired missing opening"))?
                            .replay(&r, resim)?;
                        remember(&mut seen, r.input.sequence, hash(&r.input)?);
                        latest = Some(r.decisions);
                    }
                    _ => return Err(Error::Invalid("foreign paired journal entry")),
                }
            }
        }
        Ok(Self {
            writer,
            state: state.ok_or(Error::Invalid("paired missing opening"))?,
            stop,
            seen,
            latest,
        })
    }
    pub fn apply(&mut self, event: Event) -> Result<()> {
        self.stop.check()?;
        let fingerprint = hash(&event)?;
        if let Some(old) = self.seen.get(&event.sequence) {
            return require(*old == fingerprint, "paired conflicting event retry");
        }
        if event.sequence <= self.state.sequence {
            return require(
                self.archived_input(event.sequence)? == Some(fingerprint),
                "paired conflicting/unknown archived retry",
            );
        }
        let (next, r) = self.state.plan(event)?;
        let bytes = payload(&r)?;
        self.stop.check()?;
        commit(&mut self.writer, 13, &bytes)?;
        crate::checkpoint("after-paired-commit")?;
        if r.retirement.is_some() {
            crate::checkpoint("after-paired-retirement-commit")?;
        }
        if next.rows.len() > self.state.rows.len() {
            crate::checkpoint("after-paired-fill-commit")?;
        }
        if next.cycle.as_ref().map_or(0, |c| {
            c.markets.values().filter(|m| m.payout.is_some()).count()
        }) > self.state.cycle.as_ref().map_or(0, |c| {
            c.markets.values().filter(|m| m.payout.is_some()).count()
        }) {
            crate::checkpoint("after-paired-payout-commit")?;
        }
        remember(&mut self.seen, r.input.sequence, fingerprint);
        self.latest = Some(r.decisions);
        self.state = next;
        Ok(())
    }
    fn archived_input(&mut self, sequence: u64) -> Result<Option<[u8; 32]>> {
        // Load one bounded identity block so a full-file retry does not scan
        // the archive separately for every event. Cache eviction is not amnesia:
        // all earlier identities remain in the immutable log.
        let block = sequence.saturating_sub(1) / 4096;
        let mut cache = BTreeMap::new();
        'segments: for index in 0..self.writer.segment_count() {
            let bytes = self.writer.read_segment(index)?;
            let mut tail = bytes.as_slice();
            while !tail.is_empty() {
                let frame = pm_codec::decode_at(tail, 0)
                    .map_err(|_| Error::Invalid("paired archive frame"))?;
                tail = tail
                    .get(frame.total_len()..)
                    .ok_or(Error::Invalid("paired archive length"))?;
                if frame.header.kind != 13 {
                    continue;
                }
                let r: Record = parse(frame.payload)?;
                let current = r.input.sequence.saturating_sub(1) / 4096;
                if current > block {
                    break 'segments;
                }
                if current == block {
                    cache.insert(r.input.sequence, hash(&r.input)?);
                }
            }
        }
        let result = cache.get(&sequence).copied();
        self.seen = cache;
        Ok(result)
    }
    pub(super) fn info(&self, resim: bool) -> Result<serde_json::Value> {
        let mut value = serde_json::json!({"mode":"paired-paper","strategy_driven":true,
            "input":if self.state.sources.is_some() {"recorded-stream"} else {"recorded-normalized"},"calibration":"uncalibrated","finality":"explicit-simulated-evidence",
            "live_authority":false,"resimulation_verified":resim,"policy":self.state.config.policy,
            "parameter_ref":self.state.config.parameter_ref,"config_sha256":hex::encode(hash(&self.state.config)?),
            "state_sha256":hex::encode(self.state.digest()?),"clock_ms":self.state.now,"sequence":self.state.sequence,
            "paused":self.state.paused,"balances":self.state.balances()?,"orders":self.state.orders,
            "order_retention":{"resident_limit":super::state::ORDER_LIMIT,"resident_orders":self.state.orders.len(),"allocated_orders":self.state.next_id.saturating_sub(1),
                "archived_orders":self.state.retention.as_ref().map_or(0, |r|r.archived_orders),
                "through":self.state.retention.as_ref().map_or(0, |r|r.through)},
            "executions":self.state.rows,"valuations":self.state.valuations,"latest_decisions":self.latest,
            "sources":self.state.sources.as_ref().map(|s|s.view()).transpose()?,
            "journal":{"segments":self.writer.segment_count(),"bytes":self.writer.byte_len()?,"input_cache_limit":INPUT_CACHE}});
        if let Some(cycle) = &self.state.cycle {
            let object = value
                .as_object_mut()
                .ok_or(Error::Invalid("paired info object"))?;
            object.insert("lifecycle".into(), serde_json::to_value(cycle)?);
            object.insert(
                "realized_pnl_micros".into(),
                serde_json::json!(cycle.realized()?),
            );
            object.insert(
                "finality".into(),
                serde_json::json!("public-resolution-paper-model-v1"),
            );
        }
        Ok(value)
    }
    #[cfg(feature = "paired-stream")]
    pub(super) fn control_info(&self) -> Result<serde_json::Value> {
        // A journal can hold thousands of records/control IDs. Keep socket
        // replies bounded; offline paired-info/resim retain the complete history.
        let mut value = self.info(false)?;
        let v = value
            .as_object_mut()
            .ok_or(Error::Invalid("paired info object"))?;
        let recent_orders: BTreeMap<_, _> = self.state.orders.iter().rev().take(64).collect();
        let recent_rows = self
            .state
            .rows
            .get(self.state.rows.len().saturating_sub(64)..)
            .ok_or(Error::Invalid("paired info rows"))?;
        v.insert("orders".into(), serde_json::to_value(recent_orders)?);
        v.insert("executions".into(), serde_json::to_value(recent_rows)?);
        v.remove("latest_decisions");
        v.insert("record_window".into(),serde_json::json!({"limit":64,"order_count":self.state.orders.len(),"execution_count":self.state.rows.len()}));
        if let Some(s) = v
            .get_mut("sources")
            .and_then(serde_json::Value::as_object_mut)
        {
            s.remove("requests");
            s.insert(
                "control_request_count".into(),
                serde_json::json!(self.state.sources.as_ref().map_or(0, |s| s.requests.len())),
            );
        }
        require(
            serde_json::to_vec(&value)?.len() <= pm_ctl::RESPONSE_LIMIT.saturating_sub(1024),
            "paired control view bound",
        )?;
        Ok(value)
    }
    fn view(&self, resim: bool) -> Result<String> {
        Ok(serde_json::to_string(&self.info(resim)?)?)
    }
}
pub fn run(command: &str, dir: &Path, args: &[&str]) -> Result<String> {
    let resim = command == "paired-resim";
    let owner=match (command,args) {
        #[cfg(feature="paired-stream")]
        ("paired-serve",[sources,socket])=>return super::service::serve(Owner::load(dir,false)?,Path::new(sources),Path::new(socket)),
        ("paired-init",[file])=>Owner::init(dir,serde_json::from_slice(&read(Path::new(file),1_048_576)?)?)?,
        ("paired-info"|"paired-resim",[])=>Owner::load(dir,resim)?,
        ("paired-apply",[file])=>{
            let batch:Batch=serde_json::from_slice(&read(Path::new(file),16_777_216)?)?;
            require(batch.version==1 && !batch.events.is_empty() && batch.events.len()<=4096,"paired input batch schema/bound")?;
            let mut owner=Owner::load(dir,false)?;
            for event in batch.events {owner.apply(event)?;}
            owner
        }
        _=>return Err(Error::Invalid("paired-init DIR CONFIG.json | paired-apply DIR EVENTS.json | paired-info DIR | paired-resim DIR")),
    };
    owner.view(resim)
}

#[cfg(all(test, feature = "paired-stream"))]
mod control_view_tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects
    )]
    use super::*;
    use crate::paired::{
        sources::{Bindings, PairedBinding},
        state::{Finality, Input, Kind, Order, Phase, Spec},
    };
    #[test]
    fn maximum_history_and_control_ids_still_fit_the_socket_response_budget() {
        let root = std::env::temp_dir().join(format!(
            "pm-paired-view-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let config: Config =
            serde_json::from_str(include_str!("../../../../fixtures/paired/config.json")).unwrap();
        let bindings = Bindings {
            version: 1,
            reference_provider: [8; 32],
            symbols: vec![pm_feeds::ReferenceSymbol::Btc],
            books: [Leg::Up, Leg::Down]
                .into_iter()
                .map(|leg| PairedBinding {
                    market: 1,
                    leg,
                    book: pm_feeds::BookBinding {
                        version: 2,
                        provider: [7; 32],
                        condition: [3; 32],
                        instrument: config.markets[0].token(leg).unwrap().bytes(),
                    },
                })
                .collect(),
        };
        let mut owner = Owner::init(&root.join("journal"), config).unwrap();
        owner
            .input(1_000_000, Input::StreamStart { uid: 42, bindings })
            .unwrap();
        // A rendering-capacity fixture, not execution or ledger evidence.
        for id in 1..=512 {
            owner.state.orders.insert(
                id,
                Order {
                    spec: Spec {
                        id,
                        market: 1,
                        leg: Leg::Up,
                        kind: Kind::Maker,
                        price_pips: 4000,
                        qty_micros: 10_000_000,
                        ready_ms: 1_000_250,
                        expires_ms: 1_300_000,
                    },
                    phase: Phase::Finished,
                    remaining: 0,
                    cancel_at: None,
                    cash_cap: 4_008_192,
                    spent: 4_000_000,
                    reason: "source_or_operator_fence".into(),
                },
            );
        }
        for id in 1..=4096 {
            owner.state.rows.push(Row {
                id,
                order: 1,
                market: 1,
                leg: Leg::Up,
                price_pips: 4000,
                shares: 10_000_000,
                cash: 4_000_000,
                fee: 0,
                maker: true,
                at_ms: 1_000_250,
                status: Finality::Reversed,
            });
            owner
                .state
                .sources
                .as_mut()
                .unwrap()
                .requests
                .insert(format!("{}-{id:04}", "a".repeat(123)));
        }
        assert!(
            serde_json::to_vec(&owner.info(false).unwrap())
                .unwrap()
                .len()
                > pm_ctl::RESPONSE_LIMIT
        );
        let compact = owner.control_info().unwrap();
        assert!(serde_json::to_vec(&compact).unwrap().len() < 64 * 1024);
        assert_eq!(compact["record_window"]["execution_count"], 4096);
        assert_eq!(compact["sources"]["control_request_count"], 4096);
        drop(owner);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn sequential_input_cache_stays_bounded_past_old_event_limit() {
        let mut cache = BTreeMap::new();
        for sequence in 1..=100_100 {
            remember(&mut cache, sequence, [7; 32]);
            assert!(cache.len() <= INPUT_CACHE);
        }
        assert_eq!(cache.len(), INPUT_CACHE);
        assert_eq!(cache.first_key_value().map(|(seq, _)| *seq), Some(96_005));
        assert_eq!(cache.last_key_value().map(|(seq, _)| *seq), Some(100_100));
    }
}
