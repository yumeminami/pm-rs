//! Allocate sequences in buffered rounds. A short write or sync error
//! poisons the file because a retry cannot establish which bytes are durable.
use crate::kinds::*;
use pm_codec::{encode_record, HeaderFields, MAX_ROUND_BYTES};
use std::{
    fs::File,
    io::{self, Write},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Debug, PartialEq, Eq)]
pub enum JournalError {
    Poisoned,
    Io(io::ErrorKind),
    RoundFull,
    UnknownKind,
    WrongKind,
    PayloadTooBig,
    SeqExhausted,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriterId(u64);
#[derive(Debug)]
pub struct Committed {
    #[expect(dead_code, reason = "P10 release checks the issuer")]
    writer: WriterId,
    first_seq: u64,
    last_seq: u64,
}
impl Committed {
    pub fn first_seq(&self) -> u64 {
        self.first_seq
    }
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }
}
/// recorded_sync_literal
/// ```compile_fail
/// use pm_journal::{RecordedSync, Writer};
/// let _ = RecordedSync { segment: 0, offset: 0 };
/// ```
/// ```
/// use pm_journal::{RecordedSync, Writer};
/// let point = |w: &Writer| -> RecordedSync { w.synced_point().unwrap() };
/// ```
/// recorded_sync_literal (constructor)
/// ```compile_fail
/// use pm_journal::{RecordedSync, Writer};
/// let _ = RecordedSync::new(0);
/// ```
/// ```
/// use pm_journal::{RecordedSync, Writer};
/// let point = |w: &Writer| -> RecordedSync { w.synced_point().unwrap() };
/// ```
/// recorded_sync_default
/// ```compile_fail
/// use pm_journal::{RecordedSync, Writer};
/// let _ = RecordedSync::default();
/// ```
/// ```
/// use pm_journal::{RecordedSync, Writer};
/// let point = |w: &Writer| -> RecordedSync { w.synced_point().unwrap() };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedSync {
    segment: usize,
    offset: u64,
}
impl RecordedSync {
    pub(crate) fn new(offset: u64) -> Self {
        Self { segment: 0, offset }
    }
}
pub struct Writer {
    _lock: File,
    file: File,
    run_id: u32,
    id: WriterId,
    round: Vec<u8>,
    next_seq: u64,
    last_seq: u64,
    unsynced_first: u64,
    needs_sync: bool,
    end: u64,
    synced: RecordedSync,
    poisoned: bool,
}
impl Writer {
    pub(crate) fn new(
        lock: File,
        file: File,
        run_id: u32,
        last_seq: u64,
        end: u64,
    ) -> io::Result<Self> {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let id = IDS
            .fetch_update(Relaxed, Relaxed, |n| n.checked_add(1))
            .map_err(|_| io::ErrorKind::Other)?;
        let next_seq = last_seq.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self {
            _lock: lock,
            file,
            run_id,
            id: WriterId(id),
            round: Vec::new(),
            next_seq,
            last_seq,
            unsynced_first: next_seq,
            needs_sync: false,
            end,
            synced: RecordedSync::new(end),
            poisoned: false,
        })
    }
    pub fn synced_point(&self) -> Result<RecordedSync, JournalError> {
        (!self.poisoned)
            .then_some(self.synced)
            .ok_or(JournalError::Poisoned)
    }
    pub fn append(
        &mut self,
        kind: u16,
        utc_ns: u64,
        mono_ns: u64,
        payload: &[u8],
    ) -> Result<u64, JournalError> {
        self.synced_point()?;
        if matches!(kind, PREPARED | CANCEL | SEGMENT_START) {
            return Err(JournalError::WrongKind);
        }
        let class = class(kind).ok_or(JournalError::UnknownKind)?;
        let seq = self.next_seq;
        let header = HeaderFields {
            seq,
            kind,
            schema_ver: 1,
            run_id: self.run_id,
            utc_ns,
            mono_ns,
        };
        let mut frame = Vec::new();
        encode_record(&header, payload, &mut frame).map_err(|_| JournalError::PayloadTooBig)?;
        if self.round.len().saturating_add(frame.len())
            > usize::try_from(MAX_ROUND_BYTES).unwrap_or(usize::MAX)
        {
            return Err(JournalError::RoundFull);
        }
        self.next_seq = seq.checked_add(1).ok_or(JournalError::SeqExhausted)?;
        self.round.extend(frame);
        self.last_seq = seq;
        self.needs_sync |= !matches!(class, Class::Diagnostic);
        Ok(seq)
    }
    pub fn commit(&mut self) -> Result<Option<Committed>, JournalError> {
        self.synced_point()?;
        if self.round.is_empty() {
            return Ok(None);
        }
        self.poisoned = true;
        let io_error = |e: io::Error| JournalError::Io(e.kind());
        let written = self.file.write(&self.round).map_err(io_error)?;
        if written != self.round.len() {
            return Err(JournalError::Io(io::ErrorKind::WriteZero));
        }
        let invalid = JournalError::Io(io::ErrorKind::InvalidData);
        let end = u64::try_from(written)
            .ok()
            .and_then(|n| self.end.checked_add(n))
            .ok_or(invalid)?;
        let proof = if self.needs_sync {
            self.file.sync_data().map_err(io_error)?;
            self.synced = RecordedSync::new(end);
            self.needs_sync = false;
            let first_seq = std::mem::replace(&mut self.unsynced_first, self.next_seq);
            Some(Committed {
                writer: self.id,
                first_seq,
                last_seq: self.last_seq,
            })
        } else {
            None
        };
        self.end = end;
        self.round.clear();
        self.poisoned = false;
        Ok(proof)
    }
}
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::disallowed_macros)]
mod tests {
    use super::*;
    use crate::LiveBound;
    #[test]
    fn failed_write_poisons_writer() {
        let dir = std::env::temp_dir().join(format!("pmj-{}-poison-0", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut w, _) = Writer::open_live(&dir, 0, LiveBound::Fresh).unwrap();
        w.file = File::open(dir.join(crate::open::GENESIS)).unwrap();
        w.append(6, 0, 0, b"").unwrap();
        assert!(matches!(w.commit(), Err(JournalError::Io(_))));
        assert_eq!(w.append(6, 0, 0, b""), Err(JournalError::Poisoned));
        assert!(matches!(w.commit(), Err(JournalError::Poisoned)));
        assert_eq!(w.synced_point(), Err(JournalError::Poisoned));
        drop(w);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
