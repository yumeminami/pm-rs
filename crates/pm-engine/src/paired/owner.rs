//! Bounded PMJ1 owner. Decisions and fills become visible only after durable commit.
use super::{
    config::{Config, Leg},
    decisions::Decisions,
    state::{Event, Row, State},
};
use crate::{require, Error, Result};
use pm_journal::{LiveBound, Writer};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Read, path::Path};
const SEGMENT: &str = "seg-00000000000000000001.pmj";
const JOURNAL_LIMIT: u64 = 64 * 1024 * 1024;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub paired_event: u8,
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
fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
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
fn commit(writer: &mut Writer, kind: u16, bytes: &[u8]) -> Result<()> {
    writer.append(kind, 0, 0, bytes)?;
    require(writer.commit()?.is_some(), "paired empty commit")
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
        hash(
            &serde_json::json!({"schema":"paired-state-1","config":self.config,"now":self.now,"sequence":self.sequence,
            "paused":self.paused,"next_id":self.next_id,"references":self.references,"venues":venues,"orders":self.orders,
            "executions":self.rows,"valuations":self.valuations,"balances":self.balances()?}),
        )
    }
    pub fn plan(&self, event: Event) -> Result<(Self, Record)> {
        let mut next = self.clone();
        next.ingest(&event)?;
        let decisions = next.decide()?;
        let r = Record {
            paired_event: 1,
            input: event,
            decisions,
            executions: next.execution_changes(&self.rows),
            after: next.digest()?,
        };
        Ok((next, r))
    }
    pub fn replay(&mut self, r: &Record, resim: bool) -> Result<()> {
        require(r.paired_event == 1, "paired event schema")?;
        let previous = self.rows.clone();
        self.ingest(&r.input)?;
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
    writer: Writer,
    pub state: State,
    stop: pm_journal::StopFence,
    bytes: u64,
    seen: BTreeMap<u64, [u8; 32]>,
    latest: Option<Decisions>,
}
impl Owner {
    pub fn init(dir: &Path, config: Config) -> Result<Self> {
        let state = State::new(config)?;
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        stop.check()?;
        let bytes = payload(&state.config)?;
        fs::create_dir_all(dir)?;
        let (mut writer, _) = Writer::open_live(dir, 1, LiveBound::Fresh)?;
        commit(&mut writer, 515, &bytes)?;
        Ok(Self {
            writer,
            state,
            stop,
            bytes: fs::metadata(dir.join(SEGMENT))?.len(),
            seen: BTreeMap::new(),
            latest: None,
        })
    }
    pub fn load(dir: &Path, resim: bool) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        stop.check()?;
        let (writer, report) = Writer::open_live(dir, 1, LiveBound::KnownOnDisk)?;
        require(
            report.placement_hold.is_none(),
            "paired journal recovery review required",
        )?;
        let bytes = read(&dir.join(SEGMENT), JOURNAL_LIMIT)?;
        let mut tail = bytes.as_slice();
        let mut state: Option<State> = None;
        let mut seen = BTreeMap::new();
        let mut latest = None;
        while !tail.is_empty() {
            let frame =
                pm_codec::decode_at(tail, 0).map_err(|_| Error::Invalid("paired journal frame"))?;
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
                    require(seen.len() < 100_000, "paired event capacity")?;
                    let r: Record = parse(frame.payload)?;
                    state
                        .as_mut()
                        .ok_or(Error::Invalid("paired missing opening"))?
                        .replay(&r, resim)?;
                    seen.insert(r.input.sequence, hash(&r.input)?);
                    latest = Some(r.decisions);
                }
                _ => return Err(Error::Invalid("foreign paired journal entry")),
            }
        }
        Ok(Self {
            writer,
            state: state.ok_or(Error::Invalid("paired missing opening"))?,
            stop,
            bytes: u64::try_from(bytes.len())
                .map_err(|_| Error::Invalid("paired journal length"))?,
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
        require(self.seen.len() < 100_000, "paired event capacity")?;
        let (next, r) = self.state.plan(event)?;
        let bytes = payload(&r)?;
        let total = super::add(
            self.bytes,
            super::add(
                u64::try_from(bytes.len()).map_err(|_| Error::Invalid("paired record length"))?,
                1024,
            )?,
        )?;
        require(total <= JOURNAL_LIMIT, "paired journal capacity")?;
        self.stop.check()?;
        commit(&mut self.writer, 13, &bytes)?;
        crate::checkpoint("after-paired-commit")?;
        if next.rows.len() > self.state.rows.len() {
            crate::checkpoint("after-paired-fill-commit")?;
        }
        self.seen.insert(r.input.sequence, fingerprint);
        self.latest = Some(r.decisions);
        self.state = next;
        self.bytes = total;
        Ok(())
    }
    fn view(&self, resim: bool) -> Result<String> {
        Ok(serde_json::to_string(
            &serde_json::json!({"mode":"paired-paper","strategy_driven":true,
            "input":"recorded-normalized","calibration":"uncalibrated","finality":"explicit-simulated-evidence",
            "live_authority":false,"resimulation_verified":resim,"policy":self.state.config.policy,
            "parameter_ref":self.state.config.parameter_ref,"config_sha256":hex::encode(hash(&self.state.config)?),
            "state_sha256":hex::encode(self.state.digest()?),"clock_ms":self.state.now,"sequence":self.state.sequence,
            "paused":self.state.paused,"balances":self.state.balances()?,"orders":self.state.orders,
            "executions":self.state.rows,"valuations":self.state.valuations,"latest_decisions":self.latest}),
        )?)
    }
}
pub fn run(command: &str, dir: &Path, args: &[&str]) -> Result<String> {
    let resim = command == "paired-resim";
    let owner=match (command,args) {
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
