//! One writer owns chain publication, buffered rounds and outbox identity.
//! Fact-only callers retain their restricted wrapper and separate manifest.
use super::{header, Committed, JournalError, RecordedSync, Writer};
use crate::{LiveBound, OpenError, OpenReport};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
mod format;
mod read;
mod recover;
mod scan;
use format::{read_file, segment_name, start, Seal};
pub use read::OrderRead;
#[cfg(test)]
mod tests;

const SEGMENT_LIMIT: u64 = 64 * 1024 * 1024;
const SEGMENT_COUNT: usize = 4096;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Fact,
    Orders,
}
impl Mode {
    fn manifest(self) -> &'static str {
        match self {
            Self::Fact => "fact-chain.manifest",
            Self::Orders => "order-chain.manifest",
        }
    }
    fn prefix(self) -> &'static str {
        match self {
            Self::Fact => "PMJ-FACT-CHAIN\t1\n",
            Self::Orders => "PMJ-ORDER-CHAIN\t1\n",
        }
    }
    fn file_limit(self, index: usize) -> u64 {
        // Retain an oversized legacy first file; rotate before its next new round.
        if self == Self::Orders && index == 0 {
            u64::MAX
        } else {
            SEGMENT_LIMIT
        }
    }
    fn record(self, kind: u16) -> Result<()> {
        if self == Self::Fact {
            fact(kind)
        } else if matches!(kind, crate::kinds::PREPARED | crate::kinds::CANCEL) {
            Ok(())
        } else {
            crate::kinds::append_class(kind)
                .map(|_| ())
                .map_err(Into::into)
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum SegmentError {
    Open(OpenError),
    Journal(JournalError),
    Io(io::ErrorKind),
    Invalid(&'static str),
}
impl From<OpenError> for SegmentError {
    fn from(e: OpenError) -> Self {
        Self::Open(e)
    }
}
impl From<JournalError> for SegmentError {
    fn from(e: JournalError) -> Self {
        Self::Journal(e)
    }
}
impl From<io::Error> for SegmentError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
impl std::fmt::Display for SegmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SegmentError {}
type Result<T> = std::result::Result<T, SegmentError>;
fn require(ok: bool, reason: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(SegmentError::Invalid(reason))
    }
}
fn fact(kind: u16) -> Result<()> {
    require(
        !matches!(
            crate::kinds::append_class(kind)?,
            crate::kinds::Class::Diagnostic
        ),
        "diagnostic in fact log",
    )
}

pub(super) struct Chain {
    dir: PathBuf,
    seals: Vec<Seal>,
    mode: Mode,
}
impl Chain {
    fn count(&self) -> usize {
        self.seals.len().saturating_add(1)
    }
    fn read_segment(&self, index: usize) -> Result<Vec<u8>> {
        require(index < self.count(), "segment index")?;
        let bytes = read_file(
            &self.dir.join(segment_name(index)?),
            self.mode.file_limit(index),
        )?;
        if let Some(seal) = self.seals.get(index) {
            require(
                u64::try_from(bytes.len()).ok() == Some(seal.bytes)
                    && pm_codec::sha256(&bytes) == seal.hash,
                "sealed segment changed during read",
            )?;
        }
        Ok(bytes)
    }
    fn rotate(&mut self, writer: &mut Writer) -> Result<()> {
        writer.synced_point()?;
        require(writer.round.is_empty(), "buffered rotation")?;
        require(self.count() < SEGMENT_COUNT, "segment capacity")?;
        writer.poisoned = true;
        writer.file.sync_data()?;
        crash_after("old-sync")?;
        let (bytes, hash) = format::fingerprint(
            &self.dir.join(segment_name(self.seals.len())?),
            self.mode.file_limit(self.seals.len()),
        )?;
        require(bytes == writer.end, "active length changed")?;
        let seal = Seal {
            bytes,
            last_seq: writer.last_seq,
            hash,
        };
        let seq = writer
            .last_seq
            .checked_add(1)
            .ok_or(JournalError::SeqExhausted)?;
        let first = start(writer.run_id, seq, seal.hash)?;
        let target = self.dir.join(segment_name(self.count())?);
        let tmp = target.with_added_extension("tmp");
        let mut file = File::create_new(&tmp)?;
        file.write_all(&first)?;
        file.sync_data()?;
        crash_after("segment-sync")?;
        fs::hard_link(&tmp, &target)?;
        File::open(&self.dir)?.sync_all()?;
        crash_after("segment-link")?;
        fs::remove_file(tmp)?;
        self.seals.push(seal);
        publish_manifest(&self.dir, &self.seals, self.mode)?;
        let end = u64::try_from(first.len())
            .map_err(|_| SegmentError::Invalid("segment start length"))?;
        writer.file = File::options().append(true).open(target)?;
        writer.last_seq = seq;
        writer.synced_seq = seq;
        writer.end = end;
        writer.synced = RecordedSync {
            segment: self.seals.len(),
            offset: end,
        };
        writer.poisoned = false;
        Ok(())
    }
}
fn open(dir: &Path, run_id: u32, bound: LiveBound, mode: Mode) -> Result<(Writer, OpenReport)> {
    match bound {
        LiveBound::Fresh => {
            let (mut writer, report) = Writer::open_live(dir, run_id, LiveBound::Fresh)?;
            writer.chain = Some(Chain {
                dir: dir.into(),
                seals: Vec::new(),
                mode,
            });
            Ok((writer, report))
        }
        LiveBound::KnownOnDisk => recover::open(dir, run_id, mode),
        LiveBound::Known(_) => Err(SegmentError::Invalid(match mode {
            Mode::Fact => "fact log requires disk validation",
            Mode::Orders => "order log requires disk validation",
        })),
    }
}
impl Writer {
    /// Typed order logging with bounded new segments. Reopen validates complete
    /// history and returns empty outbox queues; it never recreates a send permit.
    pub fn open_segmented_live(
        dir: &Path,
        run_id: u32,
        bound: LiveBound,
    ) -> Result<(Self, OpenReport)> {
        open(dir, run_id, bound, Mode::Orders)
    }
    pub fn journal_segments(&self) -> usize {
        self.chain.as_ref().map_or(1, Chain::count)
    }
    pub fn journal_bytes(&self) -> Result<u64> {
        match &self.chain {
            None => Ok(self.end),
            Some(chain) => chain.seals.iter().try_fold(self.end, |n, seal| {
                n.checked_add(seal.bytes)
                    .ok_or(SegmentError::Invalid("log length overflow"))
            }),
        }
    }
    /// Explicit empty-round seal; only an internal SegmentStart is committed.
    pub fn rotate_segment(&mut self) -> Result<()> {
        self.synced_point()?;
        let mut chain = self
            .chain
            .take()
            .ok_or(SegmentError::Invalid("writer has no chain"))?;
        let result = chain.rotate(self);
        self.chain = Some(chain);
        result
    }
    /// The immutable borrow prevents appends/rotation for the lifetime of replay.
    /// ```compile_fail,E0502
    /// use std::io::Read;
    /// fn rotate_during_replay(writer: &mut pm_journal::Writer) {
    ///     let mut reader = writer.journal_reader().unwrap();
    ///     writer.rotate_segment().unwrap();
    ///     reader.read(&mut [0; 1]).unwrap();
    /// }
    /// ```
    pub fn journal_reader(&self) -> Result<OrderRead<'_>> {
        self.synced_point()?;
        require(
            self.round.is_empty() && self.end == self.synced.offset,
            "uncommitted journal read",
        )?;
        let chain = self
            .chain
            .as_ref()
            .ok_or(SegmentError::Invalid("writer has no chain"))?;
        require(
            chain.mode == Mode::Orders,
            "order reader requires order chain",
        )?;
        Ok(OrderRead::new(chain, self.end))
    }
    pub(super) fn rotate_for_frame(
        &mut self,
        frame_bytes: usize,
    ) -> std::result::Result<bool, JournalError> {
        let Some(chain) = &self.chain else {
            return Ok(false);
        };
        if !self.round.is_empty() {
            return Ok(false);
        }
        let rotate = match chain.mode {
            Mode::Orders => self.end > SEGMENT_LIMIT.saturating_sub(pm_codec::MAX_ROUND_BYTES),
            Mode::Fact => {
                self.end
                    .checked_add(
                        u64::try_from(frame_bytes).map_err(|_| JournalError::PayloadTooBig)?,
                    )
                    .ok_or(JournalError::SeqExhausted)?
                    > SEGMENT_LIMIT
            }
        };
        if rotate {
            self.last_seq
                .checked_add(2)
                .ok_or(JournalError::SeqExhausted)?;
            self.rotate_segment().map_err(|error| match error {
                SegmentError::Journal(error) => error,
                SegmentError::Io(kind) => JournalError::Io(kind),
                SegmentError::Invalid(reason) => JournalError::Segment(reason),
                SegmentError::Open(_) => JournalError::Segment("segment publication"),
            })?;
        }
        Ok(rotate)
    }
}

/// Bounded segments for durable facts. No Prepared, Cancel, Outbox or SendPermit
/// methods are exposed, and its manifest cannot be opened as an order chain.
pub struct SegmentedWriter {
    writer: Writer,
}

/// Strict, read-only access to a stopped fact chain. A shared lock excludes
/// cooperating writers. No files are created, repaired or removed, even on error.
/// The caller must still validate the application's payload and completion marker.
pub struct FactArchive {
    _lock: File,
    chain: Chain,
    active_len: u64,
}
impl FactArchive {
    pub fn open(dir: &Path, run_id: u32) -> Result<Self> {
        require(fs::symlink_metadata(dir)?.is_dir(), "archive directory")?;
        let path = dir.join("LOCK");
        require(fs::symlink_metadata(&path)?.is_file(), "archive lock file")?;
        let lock = File::open(path)?;
        lock.try_lock_shared().map_err(|e| match e {
            fs::TryLockError::WouldBlock => SegmentError::Open(OpenError::Locked),
            fs::TryLockError::Error(e) => e.into(),
        })?;
        let (chain, active_len) = recover::inspect_facts(dir, run_id)?;
        Ok(Self {
            _lock: lock,
            chain,
            active_len,
        })
    }
    pub fn reader(&self) -> impl io::Read + '_ {
        OrderRead::new(&self.chain, self.active_len)
    }
    pub fn segment_count(&self) -> usize {
        self.chain.count()
    }
}
impl SegmentedWriter {
    pub fn open(dir: &Path, run_id: u32, bound: LiveBound) -> Result<(Self, OpenReport)> {
        let (writer, report) = open(dir, run_id, bound, Mode::Fact)?;
        Ok((Self { writer }, report))
    }
    pub fn segment_count(&self) -> usize {
        self.writer.journal_segments()
    }
    pub fn byte_len(&self) -> Result<u64> {
        self.writer.journal_bytes()
    }
    pub fn read_segment(&self, index: usize) -> Result<Vec<u8>> {
        self.writer
            .chain
            .as_ref()
            .ok_or(SegmentError::Invalid("missing fact chain"))?
            .read_segment(index)
    }
    pub fn commit(
        &mut self,
        kind: u16,
        utc_ns: u64,
        mono_ns: u64,
        payload: &[u8],
    ) -> Result<Committed> {
        self.writer.synced_point()?;
        fact(kind)?;
        require(
            u64::try_from(payload.len()).is_ok_and(|n| n <= u64::from(pm_codec::MAX_PAYLOAD)),
            "fact payload bound",
        )?;
        self.writer.append(kind, utc_ns, mono_ns, payload)?;
        self.writer
            .commit()?
            .ok_or(SegmentError::Invalid("fact not synced"))
    }
    pub fn rotate(&mut self) -> Result<()> {
        self.writer.rotate_segment()
    }
}
fn publish_manifest(dir: &Path, seals: &[Seal], mode: Mode) -> Result<()> {
    let path = dir.join(mode.manifest());
    let tmp = path.with_added_extension("tmp");
    let mut file = File::create_new(&tmp)?;
    file.write_all(&format::manifest(seals, mode)?)?;
    file.sync_data()?;
    crash_after("manifest-sync")?;
    fs::rename(tmp, path)?;
    crash_after("manifest-rename")?;
    File::open(dir)?.sync_all()?;
    crash_after("manifest-directory-sync")?;
    Ok(())
}
fn crash_after(step: &str) -> Result<()> {
    #[cfg(feature = "test-crash-hook")]
    #[allow(
        clippy::disallowed_methods,
        clippy::disallowed_types,
        reason = "Isolated process kill test"
    )]
    if std::env::var_os("PM_JOURNAL_TEST_CHAIN_CRASH_AFTER").as_deref() == Some(step.as_ref()) {
        use std::os::unix::process::CommandExt;
        return Err(std::process::Command::new("/bin/kill")
            .args(["-KILL", &std::process::id().to_string()])
            .exec()
            .into());
    }
    let _ = step;
    Ok(())
}
