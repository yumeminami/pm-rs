//! One writer, bounded public/control deliveries, durable input + after-state hash.
use super::{
    config::Config,
    state::{Event, Input, State},
};
use crate::{require, Error, Result};
use pm_journal::{LiveBound, Writer};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
const SEGMENT: &str = "seg-00000000000000000001.pmj";
#[cfg(test)]
mod tests;
const JOURNAL_LIMIT: u64 = 64 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    paper_event: u8,
    input: Event,
    after: [u8; 32],
}
fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(serde_json::from_slice(
        bytes
            .strip_prefix(b"paper_json=")
            .ok_or(Error::Invalid("foreign paper record"))?,
    )?)
}
fn payload<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = b"paper_json=".to_vec();
    bytes.extend(serde_json::to_vec(value)?);
    require(bytes.len() <= 950_000, "paper record bound")?;
    Ok(bytes)
}
fn commit(writer: &mut Writer, kind: u16, bytes: &[u8]) -> Result<()> {
    writer.append(kind, 0, 0, bytes)?;
    require(writer.commit()?.is_some(), "paper empty commit")
}
impl State {
    fn replay(&mut self, record: Record) -> Result<()> {
        require(record.paper_event == 1, "paper event schema")?;
        self.fold(&record.input)?;
        require(self.digest()? == record.after, "paper decision mismatch")
    }
    fn digest(&self) -> Result<[u8; 32]> {
        let bytes = serde_json::to_vec(
            &serde_json::json!({"schema":"paper-state-1","config":self.config,"runtime":self.runtime,
            "clock":self.now,"generation":self.generation,"online":self.online,"received":self.book_received_ms,
            "gaps":self.gaps,"tick":self.tick,"resolution":self.resolution,"book":self.book.state_digest()?,
            "depth":[serde_json::to_value(self.depth.bids().map(|(p,q)|(p.pips(),q.micros())).collect::<Vec<_>>())?,
                serde_json::to_value(self.depth.asks().map(|(p,q)|(p.pips(),q.micros())).collect::<Vec<_>>())?],
            "depth_time":self.depth.timestamp_ms(),"matcher":super::sim(self.matcher.state_bytes())?,
            "orders":self.execution.orders(),"executions":self.executions,"balances":self.balances()?}),
        )?;
        Ok(pm_codec::sha256(&bytes))
    }
    pub fn view(&self) -> Result<serde_json::Value> {
        let matches:Vec<_>=self.matcher.orders().map(|o|serde_json::json!({"id":o.intent.id().get(),"state":format!("{:?}",o.state),
            "remaining":o.remaining,"cash":o.matched_cash,"shares":o.matched_shares,"order_hash":null})).collect();
        Ok(
            serde_json::json!({"mode":"paper","model":self.config.model,"calibration":"uncalibrated","strategy_driven":false,
            "clock_ms":self.now,"runtime":self.runtime,"feed_ready":self.fresh(),"book":self.book.summary()?,"coverage_gaps":self.gaps,
            "state_sha256":hex::encode(self.digest()?),"orders":self.execution.orders(),"matching":matches,"balances":self.balances()?,
            "resolution":self.resolution,"execution_count":self.executions.len(),
            "recent_executions":self.executions.iter().rev().take(64).collect::<Vec<_>>()}),
        )
    }
}
struct Owner {
    writer: Writer,
    state: State,
    stop: pm_journal::StopFence,
    bytes: u64,
}
impl Owner {
    fn init(dir: &Path, config: Config) -> Result<Self> {
        let state = State::new(config)?;
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        fs::create_dir_all(dir)?;
        let (mut writer, _) = Writer::open_live(dir, 1, LiveBound::Fresh)?;
        commit(&mut writer, 515, &payload(&state.config)?)?;
        Ok(Self {
            writer,
            state,
            stop,
            bytes: fs::metadata(dir.join(SEGMENT))?.len(),
        })
    }
    fn load(dir: &Path) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        let (writer, report) = Writer::open_live(dir, 1, LiveBound::KnownOnDisk)?;
        require(
            report.placement_hold.is_none(),
            "paper journal requires recovery review",
        )?;
        let mut bytes = Vec::new();
        fs::File::open(dir.join(SEGMENT))?
            .take(JOURNAL_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        require(
            u64::try_from(bytes.len()).is_ok_and(|n| n <= JOURNAL_LIMIT),
            "paper journal bound",
        )?;
        let mut tail = bytes.as_slice();
        let mut state: Option<State> = None;
        while !tail.is_empty() {
            let frame =
                pm_codec::decode_at(tail, 0).map_err(|_| Error::Invalid("paper journal frame"))?;
            tail = tail
                .get(frame.total_len()..)
                .ok_or(Error::Invalid("paper frame length"))?;
            match frame.header.kind {
                1024 => {}
                515 => {
                    require(state.is_none(), "paper duplicate opening")?;
                    state = Some(State::new(parse(frame.payload)?)?);
                }
                13 => {
                    let r: Record = parse(frame.payload)?;
                    let s = state
                        .as_mut()
                        .ok_or(Error::Invalid("paper missing opening"))?;
                    s.replay(r)?;
                }
                _ => return Err(Error::Invalid("foreign paper entry")),
            }
        }
        Ok(Self {
            writer,
            state: state.ok_or(Error::Invalid("paper missing opening"))?,
            stop,
            bytes: u64::try_from(bytes.len())
                .map_err(|_| Error::Invalid("paper journal length"))?,
        })
    }
    fn plan(&self, event: Event) -> Result<(State, Record)> {
        let mut next = self.state.clone();
        next.fold(&event)?;
        let record = Record {
            paper_event: 1,
            input: event,
            after: next.digest()?,
        };
        Ok((next, record))
    }
    fn record(&mut self, next: State, record: Record) -> Result<()> {
        let bytes = payload(&record)?;
        let cost = u64::try_from(bytes.len()).map_err(|_| Error::Invalid("paper record length"))?;
        let total = super::add(self.bytes, super::add(cost, 1024)?)?;
        require(
            total <= JOURNAL_LIMIT,
            "paper journal capacity; start a new experiment",
        )?;
        self.stop.check()?;
        commit(&mut self.writer, 13, &bytes)?;
        crate::checkpoint("after-paper-commit")?;
        if next.executions.len() > self.state.executions.len() {
            crate::checkpoint("after-paper-fill-commit")?;
        }
        self.state = next;
        self.bytes = total;
        Ok(())
    }
    fn apply(&mut self, event: Event) -> Result<()> {
        let (next, r) = self.plan(event)?;
        self.record(next, r)
    }
}
fn milliseconds(value: Duration) -> Result<u64> {
    u64::try_from(value.as_millis()).map_err(|_| Error::Invalid("paper duration"))
}
fn wall_ms() -> Result<u64> {
    milliseconds(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid("paper wall clock"))?,
    )
}
fn serve(mut owner: Owner, socket: &Path) -> Result<String> {
    let (_server, control, uid) = crate::control_socket::start(socket)?;
    let base = wall_ms()?.max(owner.state.now);
    let start = Instant::now();
    let now = || super::add(base, milliseconds(start.elapsed())?);
    owner.apply(Event {
        at_ms: now()?,
        input: Input::Start { uid },
    })?;
    let instrument = pm_types::InstrumentId::from_decimal_str(&owner.state.config.token)?;
    let reader = pm_feeds::MarketStream::start(&owner.state.config.source, instrument)?;
    let mut last_tick = Instant::now();
    let mut reset = None;
    loop {
        owner.stop.check()?;
        let link = reader.status()?;
        if link.generation != owner.state.generation || link.online != owner.state.online {
            owner.apply(Event {
                at_ms: now()?,
                input: Input::Link {
                    generation: link.generation,
                    online: link.online,
                },
            })?;
        }
        if let Some(delivery) = reader.take()? {
            owner.apply(Event {
                at_ms: now()?,
                input: Input::Market {
                    age_ms: milliseconds(delivery.received.elapsed())?,
                    event: delivery.event,
                },
            })?;
        }
        // Recheck connection before controls: queued pre-gap books grant no new orders.
        let link = reader.status()?;
        if link.generation != owner.state.generation || link.online != owner.state.online {
            owner.apply(Event {
                at_ms: now()?,
                input: Input::Link {
                    generation: link.generation,
                    online: link.online,
                },
            })?;
        }
        if let Ok(work) = control.try_recv() {
            let request = work.request;
            let request_id = request.request_id.clone();
            if work.deadline <= Instant::now() || work.reply.is_closed() {
                continue;
            }
            let shutdown = matches!(request.action, pm_ctl::Action::Shutdown { .. });
            let response = if matches!(request.action, pm_ctl::Action::Info) {
                pm_ctl::Response::success(&request_id, owner.state.view()?)
            } else {
                let event = Event {
                    at_ms: now()?,
                    input: Input::Control {
                        uid: work.uid,
                        request,
                    },
                };
                match owner.plan(event) {
                    Ok((next, r)) => {
                        owner.record(next, r)?;
                        pm_ctl::Response::success(&request_id, owner.state.view()?)
                    }
                    Err(e) => pm_ctl::Response::error(&request_id, &format!("{e}")),
                }
            };
            let done = shutdown && response.ok;
            let _ = work.reply.send(response);
            if done {
                break;
            }
        }
        if last_tick.elapsed() >= Duration::from_millis(100) {
            owner.apply(Event {
                at_ms: now()?,
                input: Input::Clock,
            })?;
            last_tick = Instant::now();
        }
        if link.online
            && reset != Some(link.generation)
            && owner.state.book.generation() == link.generation
            && !owner.state.matcher.ready()
            && owner.state.book.summary()?.sequence > 0
        {
            reader.resnapshot(link.generation)?;
            reset = Some(link.generation);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(serde_json::to_string(&owner.state.view()?)?)
}
pub fn run(command: &str, dir: &Path, args: &[&str]) -> Result<String> {
    let owner = match (command, args) {
        ("paper-init", [file]) => Owner::init(
            dir,
            serde_json::from_slice(&crate::engine::read_input(Path::new(file))?)?,
        )?,
        ("paper-info", []) => Owner::load(dir)?,
        ("paper-serve", [socket]) => return serve(Owner::load(dir)?, Path::new(socket)),
        _ => {
            return Err(Error::Invalid(
                "paper-init DIR CONFIG.json | paper-serve DIR SOCKET | paper-info DIR",
            ))
        }
    };
    Ok(serde_json::to_string(&owner.state.view()?)?)
}
