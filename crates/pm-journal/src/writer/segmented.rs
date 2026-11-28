//! Fact-only rotation holds the same directory lock through manifest publication.
//! A failed publication poisons the inner writer before any new input is visible.
use super::{header, Committed, JournalError, RecordedSync, Writer};
use crate::{LiveBound, OpenError, OpenReport};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
mod format;
mod recover;
use format::{read_file, segment_name, start, Seal, MANIFEST};
#[cfg(test)]
mod tests;

const SEGMENT_LIMIT: u64 = 64 * 1024 * 1024;
const SEGMENT_COUNT: usize = 4096;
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

/// Bounded segments for durable facts. Deliberately has no Prepared, Cancel,
/// Outbox or SendPermit methods. It is not a replacement for the live writer.
pub struct SegmentedWriter {
    writer: Writer,
    dir: PathBuf,
    seals: Vec<Seal>,
}
impl SegmentedWriter {
    pub fn open(dir: &Path, run_id: u32, bound: LiveBound) -> Result<(Self, OpenReport)> {
        match bound {
            LiveBound::Fresh => {
                let (writer, report) = Writer::open_live(dir, run_id, LiveBound::Fresh)?;
                Ok((
                    Self {
                        writer,
                        dir: dir.into(),
                        seals: Vec::new(),
                    },
                    report,
                ))
            }
            LiveBound::KnownOnDisk => recover::open(dir, run_id),
            LiveBound::Known(_) => Err(SegmentError::Invalid("fact log requires disk validation")),
        }
    }
    pub fn segment_count(&self) -> usize {
        self.seals.len().saturating_add(1)
    }
    pub fn byte_len(&self) -> Result<u64> {
        self.seals.iter().try_fold(self.writer.end, |n, seal| {
            n.checked_add(seal.bytes)
                .ok_or(SegmentError::Invalid("log length overflow"))
        })
    }
    /// Index is zero-based. The writer retains directory ownership during reads.
    pub fn read_segment(&self, index: usize) -> Result<Vec<u8>> {
        require(index < self.segment_count(), "segment index")?;
        let bytes = read_file(&self.dir.join(segment_name(index)?), SEGMENT_LIMIT)?;
        if let Some(seal) = self.seals.get(index) {
            require(
                u64::try_from(bytes.len()).ok() == Some(seal.bytes)
                    && pm_codec::sha256(&bytes) == seal.hash,
                "sealed segment changed during read",
            )?;
        }
        Ok(bytes)
    }
    /// Commit exactly one non-private fact. Rotation never splits a frame.
    pub fn commit(
        &mut self,
        kind: u16,
        utc_ns: u64,
        mono_ns: u64,
        payload: &[u8],
    ) -> Result<Committed> {
        self.writer.synced_point()?;
        fact(kind)?;
        let size = u64::try_from(payload.len()).map_err(|_| JournalError::PayloadTooBig)?;
        require(
            size <= u64::from(pm_codec::MAX_PAYLOAD),
            "fact payload bound",
        )?;
        let frame = size.checked_add(44).ok_or(JournalError::PayloadTooBig)?;
        let end = self
            .writer
            .end
            .checked_add(frame)
            .ok_or(JournalError::SeqExhausted)?;
        if end > SEGMENT_LIMIT {
            self.rotate()?;
        }
        self.writer.append(kind, utc_ns, mono_ns, payload)?;
        self.writer
            .commit()?
            .ok_or(SegmentError::Invalid("fact not synced"))
    }
    /// Seal at an explicit owner boundary, even before the byte limit. Only a
    /// new SegmentStart is committed; application state is unchanged.
    pub fn rotate(&mut self) -> Result<()> {
        self.writer.synced_point()?;
        require(self.writer.round.is_empty(), "buffered rotation")?;
        require(self.segment_count() < SEGMENT_COUNT, "segment capacity")?;
        self.writer.poisoned = true;
        self.writer.file.sync_data()?;
        crash_after("old-sync")?;
        let bytes = self.read_segment(self.seals.len())?;
        require(
            u64::try_from(bytes.len()).ok() == Some(self.writer.end),
            "active length changed",
        )?;
        let seal = Seal {
            bytes: self.writer.end,
            last_seq: self.writer.last_seq,
            hash: pm_codec::sha256(&bytes),
        };
        drop(bytes);
        let seq = self
            .writer
            .last_seq
            .checked_add(1)
            .ok_or(JournalError::SeqExhausted)?;
        let first = start(self.writer.run_id, seq, seal.hash)?;
        let target = self.dir.join(segment_name(self.segment_count())?);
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
        publish_manifest(&self.dir, &self.seals)?;
        let end = u64::try_from(first.len())
            .map_err(|_| SegmentError::Invalid("segment start length"))?;
        self.writer.file = File::options().append(true).open(target)?;
        self.writer.last_seq = seq;
        self.writer.synced_seq = seq;
        self.writer.end = end;
        self.writer.synced = RecordedSync {
            segment: self.seals.len(),
            offset: end,
        };
        self.writer.poisoned = false;
        Ok(())
    }
}
fn publish_manifest(dir: &Path, seals: &[Seal]) -> Result<()> {
    let path = dir.join(MANIFEST);
    let tmp = path.with_added_extension("tmp");
    let mut file = File::create_new(&tmp)?;
    file.write_all(&format::manifest(seals)?)?;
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
