//! Store bounded, append-only account facts and shared heartbeats. Hash links
//! preserve segment order and acknowledged torn tails. Rejected: rewriting
//! crash-damaged segments or deleting history to satisfy the cap.
use crate::{
    invalid,
    registry::{hash, hex},
    wire::{
        event::WindowId,
        record::{AccountVariant, RecordKind},
    },
};
use pm_strategy::{Record, StrategyId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

const HOUR_MS: u64 = 3_600_000;
const BUFFER: usize = 1024 * 1024;

#[derive(Debug)]
pub enum Error {
    Cap,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Io(error.into())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    kind: String,
    version: u32,
    stream: String,
    segment: u64,
    utc_hour: u64,
    prev_file_sha256: Option<String>,
    prev_torn_tail: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Fact {
    pub seq: u64,
    pub at_ms: u64,
    #[serde(flatten)]
    pub body: Body,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "entry")]
pub(crate) enum Body {
    Session {
        kind: SessionKind,
        run_id: u64,
        version: String,
        config_digest: String,
    },
    Heartbeat {
        kind: HeartbeatKind,
        evidence: Value,
    },
    Record {
        id: String,
        variant: AccountVariant,
        window: Option<WindowId>,
        #[serde(flatten)]
        kind: RecordKind,
        decision_hash: Option<String>,
    },
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) enum SessionKind {
    Session,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) enum HeartbeatKind {
    Heartbeat,
}

impl Fact {
    pub(crate) fn record(&self, id: StrategyId) -> io::Result<Option<Record>> {
        let Body::Record {
            id: journal_id,
            variant,
            window,
            kind,
            ..
        } = &self.body
        else {
            return Ok(None);
        };
        if journal_id != id.0 {
            return Err(invalid("journal strategy mismatch"));
        }
        let kind = kind
            .clone()
            .into_core()
            .ok_or_else(|| invalid("invalid journal record"))?;
        Ok(Some(Record {
            variant: (*variant).into(),
            strategy_id: id,
            at_ms: self.at_ms,
            window: window.map(Into::into),
            kind,
        }))
    }
}

#[derive(Serialize)]
pub struct Closed {
    file: String,
    sha256: String,
    torn_tail: bool,
}

struct Active {
    writer: Option<BufWriter<File>>,
    path: PathBuf,
    hash: Sha256,
    size: u64,
    hour: u64,
}

#[derive(Default)]
struct Stream {
    seq: u64,
    segment: u64,
    previous: Option<String>,
    torn: bool,
    decision_hash: Option<String>,
    closed: Vec<Closed>,
    active: Option<Active>,
}

pub struct Journal {
    root: PathBuf,
    streams: BTreeMap<String, Stream>,
    bytes: u64,
    cap: u64,
    segment_bytes: u64,
    pub(crate) latest_ms: u64,
    pub(crate) last_run_id: Option<u64>,
    pub(crate) last_heartbeat_s: Option<u64>,
}

impl Journal {
    pub fn new(root: &Path, cap: u64, segment_bytes: u64) -> Self {
        Self {
            root: root.into(),
            streams: BTreeMap::new(),
            bytes: 0,
            cap,
            segment_bytes,
            latest_ms: 0,
            last_run_id: None,
            last_heartbeat_s: None,
        }
    }

    pub(crate) fn recover(
        &mut self,
        mut fold: impl FnMut(&str, Fact) -> io::Result<()>,
    ) -> io::Result<()> {
        let accounts = self.root.join("accounts");
        if accounts.exists() {
            for entry in fs::read_dir(accounts)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    return Err(invalid("unexpected account journal path"));
                }
                let key = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid("invalid stream name"))?;
                self.recover_stream(&format!("accounts/{key}"), &mut fold)?;
            }
        }
        self.recover_stream("heartbeat", &mut fold)
    }

    fn recover_stream(
        &mut self,
        key: &str,
        fold: &mut impl FnMut(&str, Fact) -> io::Result<()>,
    ) -> io::Result<()> {
        let dir = self.root.join(key);
        if !dir.exists() {
            return Ok(());
        }
        let mut files = fs::read_dir(&dir)?
            .map(|entry| {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    return Err(invalid("unexpected journal path"));
                }
                Ok(entry.path())
            })
            .collect::<io::Result<Vec<_>>>()?;
        files.sort();
        let mut stream = Stream::default();
        for path in files {
            stream.segment = stream
                .segment
                .checked_add(1)
                .ok_or_else(|| invalid("segment overflow"))?;
            if path != segment_path(&dir, stream.segment)? {
                return Err(invalid("missing or unexpected journal segment"));
            }
            let (bytes, latest) = stream.read_segment(&path, key, |fact| {
                if let Body::Session { run_id, .. } = &fact.body {
                    self.last_run_id = Some(self.last_run_id.map_or(*run_id, |id| id.max(*run_id)));
                }
                if matches!(fact.body, Body::Heartbeat { .. }) {
                    let second = fact.at_ms / 1000;
                    if self.last_heartbeat_s.is_some_and(|prior| prior >= second) {
                        return Err(invalid("duplicate or out-of-order heartbeat"));
                    }
                    self.last_heartbeat_s = Some(second);
                }
                fold(key, fact)
            })?;
            self.latest_ms = self.latest_ms.max(latest);
            self.bytes = self
                .bytes
                .checked_add(bytes)
                .ok_or_else(|| invalid("journal size overflow"))?;
        }
        self.streams.insert(key.to_owned(), stream);
        Ok(())
    }

    pub(crate) fn has_history(&self) -> bool {
        self.bytes != 0
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.bytes >= self.cap
    }

    pub(crate) fn write(&mut self, key: &str, at_ms: u64, body: Body) -> Result<(), Error> {
        let stream = self.streams.entry(key.into()).or_default();
        let seq = stream
            .seq
            .checked_add(1)
            .ok_or_else(|| invalid("journal sequence overflow"))?;
        let mut fact = Fact { seq, at_ms, body };
        let decision_hash = chain_decision(&mut fact, stream.decision_hash.as_deref(), false)?;
        let line = encode(&fact)?;
        let hour = at_ms / HOUR_MS;
        let len = length(&line)?;
        let rotate = stream.active.as_ref().is_none_or(|active| {
            active.hour != hour || active.size.saturating_add(len) > self.segment_bytes
        });
        if rotate {
            stream.close(key)?;
        }
        let header = if rotate {
            Some(stream.header(key, hour)?)
        } else {
            None
        };
        let header_len = header.as_ref().map_or(Ok(0), |(_, bytes)| length(bytes))?;
        let total = self
            .bytes
            .checked_add(header_len)
            .and_then(|n| n.checked_add(len))
            .ok_or(Error::Cap)?;
        if total > self.cap {
            return Err(Error::Cap);
        }
        if let Some((segment, bytes)) = header {
            stream.open(&self.root.join(key), segment, hour, &bytes)?;
            File::open(&self.root)?.sync_all()?;
        }
        let active = stream
            .active
            .as_mut()
            .ok_or_else(|| invalid("journal writer missing"))?;
        active.write(&line)?;
        self.bytes = total;
        stream.seq = seq;
        if decision_hash.is_some() {
            stream.decision_hash = decision_hash;
        }
        self.latest_ms = self.latest_ms.max(at_ms);
        Ok(())
    }

    pub(crate) fn sync(&mut self) -> io::Result<()> {
        for stream in self.streams.values_mut() {
            if let Some(active) = &mut stream.active {
                active.sync()?;
            }
        }
        Ok(())
    }

    pub(crate) fn close(&mut self) -> io::Result<()> {
        let mut first = None;
        for (key, stream) in &mut self.streams {
            if let Err(error) = stream.close(key) {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub(crate) fn closed(&self) -> impl Iterator<Item = &Closed> {
        self.streams.values().flat_map(|stream| &stream.closed)
    }
}

impl Stream {
    fn header(&self, key: &str, hour: u64) -> io::Result<(u64, Vec<u8>)> {
        let segment = self
            .segment
            .checked_add(1)
            .ok_or_else(|| invalid("segment overflow"))?;
        let header = Header {
            kind: "Header".into(),
            version: 1,
            stream: key.into(),
            segment,
            utc_hour: hour,
            prev_file_sha256: self.previous.clone(),
            prev_torn_tail: self.torn,
        };
        Ok((segment, encode(&header)?))
    }

    fn open(&mut self, dir: &Path, segment: u64, hour: u64, header: &[u8]) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let path = segment_path(dir, segment)?;
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        let mut active = Active {
            writer: Some(BufWriter::with_capacity(BUFFER, file)),
            path,
            hash: Sha256::new(),
            size: 0,
            hour,
        };
        active.write(header)?;
        active.sync()?;
        File::open(dir)?.sync_all()?;
        if let Some(parent) = dir.parent() {
            File::open(parent)?.sync_all()?;
        }
        self.active = Some(active);
        self.segment = segment;
        self.torn = false;
        Ok(())
    }

    fn close(&mut self, key: &str) -> io::Result<()> {
        if let Some(mut active) = self.active.take() {
            if active.writer.is_none() {
                return Ok(());
            }
            active.sync()?;
            self.remember(key, &active.path, hex(&active.hash.finalize()), false)?;
        }
        Ok(())
    }

    fn remember(&mut self, key: &str, path: &Path, sha256: String, torn: bool) -> io::Result<()> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid("invalid segment filename"))?;
        self.previous = Some(sha256.clone());
        self.torn = torn;
        self.closed.push(Closed {
            file: format!("{key}/{name}"),
            sha256,
            torn_tail: torn,
        });
        Ok(())
    }

    fn read_segment(
        &mut self,
        path: &Path,
        key: &str,
        mut fold: impl FnMut(Fact) -> io::Result<()>,
    ) -> io::Result<(u64, u64)> {
        let mut reader = BufReader::new(File::open(path)?);
        let mut bytes = Vec::new();
        let mut digest = Sha256::new();
        let mut size: u64 = 0;
        let mut latest = 0;
        let mut torn = false;
        let mut header = None;
        while bounded_line(&mut reader, &mut bytes)? != 0 {
            digest.update(&bytes);
            size = size
                .checked_add(length(&bytes)?)
                .ok_or_else(|| invalid("segment size overflow"))?;
            if bytes.last() != Some(&b'\n') {
                torn = true;
                break;
            }
            if let Some(hour) = header {
                let mut fact: Fact = serde_json::from_slice(&bytes)?;
                if self.seq.checked_add(1) != Some(fact.seq) || fact.at_ms / HOUR_MS != hour {
                    return Err(invalid("invalid journal sequence or UTC hour"));
                }
                if let Some(next) = chain_decision(&mut fact, self.decision_hash.as_deref(), true)?
                {
                    self.decision_hash = Some(next);
                }
                self.seq = fact.seq;
                latest = latest.max(fact.at_ms);
                fold(fact)?;
            } else {
                let line: Header = serde_json::from_slice(&bytes)?;
                if line.kind != "Header"
                    || line.version != 1
                    || line.stream != key
                    || line.segment != self.segment
                    || line.prev_file_sha256 != self.previous
                    || line.prev_torn_tail != self.torn
                {
                    return Err(invalid("broken journal segment chain"));
                }
                header = Some(line.utc_hour);
            }
            bytes.clear();
        }
        if header.is_none() {
            torn = true;
        }
        self.remember(key, path, hex(&digest.finalize()), torn)?;
        Ok((size, latest))
    }
}

impl Active {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_operation(|writer| writer.write_all(bytes))?;
        self.hash.update(bytes);
        self.size = self
            .size
            .checked_add(length(bytes)?)
            .ok_or_else(|| invalid("segment size overflow"))?;
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.write_operation(|writer| {
            writer.flush()?;
            writer.get_ref().sync_data()
        })
    }

    fn write_operation(
        &mut self,
        operation: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
    ) -> io::Result<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| invalid("disabled journal writer"))?;
        let result = operation(writer);
        if result.is_err() {
            // Drop without BufWriter's implicit retry. Recovery handles any
            // partial write from this descriptor.
            if let Some(writer) = self.writer.take() {
                let _ = writer.into_parts();
            }
        }
        result
    }
}

fn segment_path(dir: &Path, seq: u64) -> io::Result<PathBuf> {
    if seq > 99_999_999 {
        return Err(invalid("segment sequence exhausted"));
    }
    Ok(dir.join(format!("seg-{seq:08}.jsonl")))
}

pub(crate) fn bounded_line(reader: &mut impl BufRead, bytes: &mut Vec<u8>) -> io::Result<usize> {
    let size = reader
        .take(u64::try_from(BUFFER).map_err(io::Error::other)?)
        .read_until(b'\n', bytes)?;
    if size >= BUFFER {
        return Err(invalid("JSONL record exceeds journal buffer"));
    }
    Ok(size)
}

fn length(bytes: &[u8]) -> io::Result<u64> {
    u64::try_from(bytes.len()).map_err(io::Error::other)
}

fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if bytes.len() >= BUFFER {
        return Err(invalid("journal record exceeds buffer"));
    }
    Ok(bytes)
}

fn chain_decision(
    fact: &mut Fact,
    prior: Option<&str>,
    verify: bool,
) -> io::Result<Option<String>> {
    let Body::Record {
        kind,
        decision_hash,
        ..
    } = &mut fact.body
    else {
        return Ok(None);
    };
    if !matches!(kind, RecordKind::Decision { .. }) {
        if decision_hash.is_some() {
            return Err(invalid("unexpected decision hash"));
        }
        return Ok(None);
    }
    let stored = decision_hash.take();
    let digest = hex(&hash(&serde_json::to_vec(&(prior, &fact))?));
    if verify && stored.as_deref() != Some(&digest) {
        return Err(invalid("broken decision hash chain"));
    }
    if let Body::Record { decision_hash, .. } = &mut fact.body {
        *decision_hash = Some(digest.clone());
    }
    Ok(Some(digest))
}
