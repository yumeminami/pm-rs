//! Store bounded, append-only account facts and shared heartbeats. Hash links
//! preserve segment order and acknowledged torn tails. Rejected: rewriting
//! crash-damaged segments or deleting account history to satisfy a cap.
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
    AccountCap,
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
    bytes: u64,
    seq: u64,
    segment: u64,
    previous: Option<String>,
    torn: bool,
    decision_hash: Option<String>,
    needs_seq_anchor: bool,
    closed: Vec<Closed>,
    active: Option<Active>,
}

pub(crate) struct Corruption {
    pub path: PathBuf,
    pub line: Option<u64>,
    pub error: io::Error,
    header: bool,
}

impl Corruption {
    pub(crate) fn new(path: &Path, line: Option<u64>, error: io::Error) -> Self {
        Self {
            path: path.into(),
            line,
            error,
            header: false,
        }
    }

    fn header(path: &Path, error: io::Error) -> Self {
        Self {
            header: true,
            ..Self::new(path, Some(1), error)
        }
    }

    fn into_io(self) -> io::Error {
        let location = self.line.map_or_else(
            || self.path.display().to_string(),
            |line| format!("{}:{line}", self.path.display()),
        );
        io::Error::new(self.error.kind(), format!("{location}: {}", self.error))
    }
}

pub struct Journal {
    root: PathBuf,
    streams: BTreeMap<String, Stream>,
    account_cap: u64,
    heartbeat_cap: u64,
    segment_bytes: u64,
    pub(crate) latest_ms: u64,
    pub(crate) last_run_id: Option<u64>,
    pub(crate) last_heartbeat_s: Option<u64>,
}

impl Journal {
    pub fn new(root: &Path, account_cap: u64, heartbeat_cap: u64, segment_bytes: u64) -> Self {
        Self {
            root: root.into(),
            streams: BTreeMap::new(),
            account_cap,
            heartbeat_cap,
            segment_bytes,
            latest_ms: 0,
            last_run_id: None,
            last_heartbeat_s: None,
        }
    }

    pub(crate) fn recover(
        &mut self,
        mut fold: impl FnMut(&str, Fact) -> io::Result<()>,
        mut quarantine: impl FnMut(StrategyId, Corruption),
    ) -> io::Result<()> {
        let accounts = self.root.join("accounts");
        let entries = match fs::read_dir(&accounts) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(Corruption::new(&accounts, None, error).into_io()),
        };
        let mut entries = entries
            .into_iter()
            .flatten()
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| Corruption::new(&accounts, None, error).into_io())?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or_default();
            let (id, suffix) = name.split_once('@').unwrap_or((name, ""));
            let id = pm_strategy::strategies::IDS
                .iter()
                .copied()
                .find(|known| *known == id);
            if let Some(id) = id.filter(|_| {
                !name.contains('@')
                    || matches!(suffix, "L500" | "L2000" | "D50" | "S1" | "S2" | "S3")
            }) {
                let key = format!("accounts/{name}");
                let result = match entry.file_type() {
                    Ok(kind) if kind.is_dir() => self.recover_stream(&key, &mut fold),
                    Ok(_) => Err(Corruption::new(
                        &entry.path(),
                        None,
                        invalid("expected an account journal directory"),
                    )),
                    Err(error) => Err(Corruption::new(&entry.path(), None, error)),
                };
                if let Err(error) = result {
                    if error.header {
                        return Err(error.into_io());
                    }
                    quarantine(StrategyId(id), error);
                }
            } else {
                return Err(Corruption::new(
                    &entry.path(),
                    None,
                    invalid("invalid account journal stream"),
                )
                .into_io());
            }
        }
        self.recover_stream("heartbeat", &mut fold)
            .map_err(Corruption::into_io)
    }

    fn recover_stream(
        &mut self,
        key: &str,
        fold: &mut impl FnMut(&str, Fact) -> io::Result<()>,
    ) -> Result<(), Corruption> {
        let dir = self.root.join(key);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound && key == "heartbeat" => {
                return Ok(())
            }
            Err(error) => return Err(Corruption::new(&dir, None, error)),
        };
        let mut files = Vec::new();
        let mut stream = Stream::default();
        for entry in entries {
            let entry = entry.map_err(|error| Corruption::new(&dir, None, error))?;
            let path = entry.path();
            let metadata = entry
                .metadata()
                .map_err(|error| Corruption::new(&path, None, error))?;
            if !metadata.is_file() {
                return Err(Corruption::new(
                    &path,
                    None,
                    invalid("unexpected journal path"),
                ));
            }
            stream.bytes = stream.bytes.saturating_add(metadata.len());
            files.push(path);
        }
        files.sort();
        let mut last_run_id = self.last_run_id;
        let mut last_heartbeat_s = self.last_heartbeat_s;
        let mut latest_ms = self.latest_ms;
        for path in files {
            // A retained heartbeat suffix starts at its own segment and sequence.
            let retained_prefix = key == "heartbeat"
                && stream.segment == 0
                && segment_path(&dir, 1).as_ref().ok() != Some(&path);
            if retained_prefix {
                stream.needs_seq_anchor = true;
                stream.segment = segment_number(&path)
                    .ok_or_else(|| Corruption::header(&path, invalid("invalid segment filename")))?
                    .saturating_sub(1);
            }
            stream.segment = stream.segment.saturating_add(1);
            if segment_path(&dir, stream.segment).as_ref().ok() != Some(&path) {
                return Err(Corruption::new(
                    &path,
                    None,
                    invalid("missing or unexpected journal segment"),
                ));
            }
            let latest = stream.read_segment(&path, key, retained_prefix, |fact| {
                if let Body::Session { run_id, .. } = &fact.body {
                    last_run_id = Some(last_run_id.map_or(*run_id, |id| id.max(*run_id)));
                }
                if matches!(fact.body, Body::Heartbeat { .. }) {
                    let second = fact.at_ms / 1000;
                    if last_heartbeat_s.is_some_and(|prior| prior >= second) {
                        return Err(invalid("duplicate or out-of-order heartbeat"));
                    }
                    last_heartbeat_s = Some(second);
                }
                fold(key, fact)
            })?;
            latest_ms = latest_ms.max(latest);
        }
        self.last_run_id = last_run_id;
        self.last_heartbeat_s = last_heartbeat_s;
        self.latest_ms = latest_ms;
        self.streams.insert(key.to_owned(), stream);
        Ok(())
    }

    pub(crate) fn has_history(&self) -> bool {
        self.streams.values().any(|stream| stream.bytes != 0)
    }

    pub(crate) fn account_exhausted(&self, key: &str) -> bool {
        self.streams
            .get(key)
            .is_some_and(|stream| stream.bytes >= self.account_cap)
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
        let segment_limit = if key == "heartbeat" {
            self.segment_bytes.min(self.heartbeat_cap)
        } else {
            self.segment_bytes
        };
        let rotate = stream.active.as_ref().is_none_or(|active| {
            active.hour != hour || active.size.saturating_add(len) > segment_limit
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
        let total = stream
            .bytes
            .checked_add(header_len)
            .and_then(|n| n.checked_add(len))
            .ok_or_else(|| invalid("journal size overflow"))?;
        if key != "heartbeat" && total > self.account_cap {
            return Err(Error::AccountCap);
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
        stream.bytes = total;
        stream.seq = seq;
        if decision_hash.is_some() {
            stream.decision_hash = decision_hash;
        }
        if key == "heartbeat" {
            stream.trim_heartbeat(&self.root, self.heartbeat_cap)?;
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
    fn trim_heartbeat(&mut self, root: &Path, cap: u64) -> io::Result<()> {
        let mut removed = 0_usize;
        for closed in &self.closed {
            if self.bytes <= cap {
                break;
            }
            let path = root.join(&closed.file);
            let bytes = fs::metadata(&path)?.len();
            fs::remove_file(path)?;
            self.bytes = self.bytes.saturating_sub(bytes);
            removed = removed.saturating_add(1);
        }
        if removed != 0 {
            self.closed.drain(..removed);
            File::open(root.join("heartbeat"))?.sync_all()?;
        }
        Ok(())
    }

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
        retained_prefix: bool,
        fold: impl FnMut(Fact) -> io::Result<()>,
    ) -> Result<u64, Corruption> {
        let file = File::open(path).map_err(|error| Corruption::new(path, None, error))?;
        let mut reader = BufReader::new(file);
        let mut bytes = Vec::new();
        let mut digest = Sha256::new();
        bounded_line(&mut reader, &mut bytes).map_err(|error| Corruption::header(path, error))?;
        digest.update(&bytes);
        // A crash can leave a segment with only a partial header.
        if bytes.last() != Some(&b'\n') {
            self.remember(key, path, hex(&digest.finalize()), true)
                .map_err(|error| Corruption::new(path, Some(1), error))?;
            return Ok(0);
        }
        let header: Header = serde_json::from_slice(&bytes)
            .map_err(|error| Corruption::header(path, error.into()))?;
        if header.kind != "Header"
            || header.version != 1
            || header.stream != key
            || header.segment != self.segment
        {
            return Err(Corruption::header(path, invalid("invalid journal header")));
        }
        if retained_prefix {
            self.previous = header.prev_file_sha256.clone();
            self.torn = header.prev_torn_tail;
        }
        // A link mismatch may be the first evidence of damage in an earlier record.
        if header.prev_file_sha256 != self.previous || header.prev_torn_tail != self.torn {
            return Err(Corruption::new(
                path,
                Some(1),
                invalid("broken journal segment chain"),
            ));
        }
        let mut line = 2;
        let (latest, torn) = self
            .fold_segment(&mut reader, header.utc_hour, &mut digest, fold, &mut line)
            .map_err(|error| Corruption::new(path, Some(line), error))?;
        self.remember(key, path, hex(&digest.finalize()), torn)
            .map_err(|error| Corruption::new(path, Some(line), error))?;
        Ok(latest)
    }

    fn fold_segment(
        &mut self,
        mut reader: impl BufRead,
        hour: u64,
        digest: &mut Sha256,
        mut fold: impl FnMut(Fact) -> io::Result<()>,
        line: &mut u64,
    ) -> io::Result<(u64, bool)> {
        let mut bytes = Vec::new();
        let mut latest = 0;
        while bounded_line(&mut reader, &mut bytes)? != 0 {
            digest.update(&bytes);
            if bytes.last() != Some(&b'\n') {
                return Ok((latest, true));
            }
            let mut fact: Fact = serde_json::from_slice(&bytes)?;
            if self.needs_seq_anchor {
                self.seq = fact.seq.saturating_sub(1);
                self.needs_seq_anchor = false;
            }
            if self.seq.checked_add(1) != Some(fact.seq) || fact.at_ms / HOUR_MS != hour {
                return Err(invalid("invalid journal sequence or UTC hour"));
            }
            if let Some(next) = chain_decision(&mut fact, self.decision_hash.as_deref(), true)? {
                self.decision_hash = Some(next);
            }
            self.seq = fact.seq;
            latest = latest.max(fact.at_ms);
            fold(fact)?;
            *line = line.saturating_add(1);
            bytes.clear();
        }
        Ok((latest, false))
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

fn segment_number(path: &Path) -> Option<u64> {
    path.file_name()?
        .to_str()?
        .strip_prefix("seg-")?
        .strip_suffix(".jsonl")?
        .parse()
        .ok()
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
