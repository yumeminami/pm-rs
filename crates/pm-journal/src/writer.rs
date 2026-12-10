//! Slice B allows one Prepared per `IntentId` across buffered appends and reopen.
//! Allocate sequences in buffered rounds. A short write or sync error
//! poisons the file because a retry cannot establish which bytes are durable.
//! WriterId is a process-local counter; ids restart at 1 per process, the issuer check is in-process only, and 2^64 opens are unreachable so wrap is ignored.
use crate::kinds::*;
use crate::{outbox::Queues, Cancel, Pending, Prepared};
use pm_codec::{encode_record, HeaderFields, MAX_ROUND_BYTES};
use pm_types::{CancelOrder, PlaceOrder};
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

mod segmented;
pub use segmented::{FactArchive, OrderRead, SegmentError, SegmentedWriter};

static IDS: AtomicU64 = AtomicU64::new(1);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriterId(u64);

#[derive(Debug, PartialEq, Eq)]
pub enum JournalError {
    Poisoned,
    Io(ErrorKind),
    RoundFull,
    UnknownKind,
    WrongKind,
    MalformedRequest,
    DuplicateIntent,
    DuplicateHash,
    Reservation,
    PayloadTooBig,
    SeqExhausted,
    Segment(&'static str),
}
#[derive(Debug)]
pub struct Committed {
    pub(crate) writer: WriterId,
    first_seq: u64,
    last_seq: u64,
}
/// The writer is fenced until the sole outstanding round returns durable.
pub struct BackgroundCommit {
    file: File,
    bytes: Vec<u8>,
    proof: Committed,
    end: u64,
}

/// Only a successful write and sync can construct a durable background round.
pub struct DurableRound {
    proof: Committed,
    end: u64,
}

impl BackgroundCommit {
    pub fn persist(mut self) -> Result<DurableRound> {
        let io_error = |error: io::Error| JournalError::Io(error.kind());
        if self.file.write(&self.bytes).map_err(io_error)? != self.bytes.len() {
            return Err(JournalError::Io(ErrorKind::WriteZero));
        }
        self.file.sync_data().map_err(io_error)?;
        Ok(DurableRound {
            proof: self.proof,
            end: self.end,
        })
    }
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
/// ```compile_fail,E0451
/// use pm_journal::{RecordedSync, Writer};
/// let _ = RecordedSync { segment: 0, offset: 0 };
/// ```
/// ```
/// use pm_journal::{RecordedSync, Writer};
/// let point = |w: &Writer| -> RecordedSync { w.synced_point().unwrap() };
/// ```
/// recorded_sync_literal (constructor)
/// ```compile_fail,E0599
/// use pm_journal::{RecordedSync, Writer};
/// let _ = RecordedSync::new(0);
/// ```
/// ```
/// use pm_journal::{RecordedSync, Writer};
/// let point = |w: &Writer| -> RecordedSync { w.synced_point().unwrap() };
/// ```
/// recorded_sync_default
/// ```compile_fail,E0599
/// use pm_journal::{RecordedSync, Writer};
/// let _ = RecordedSync::default();
/// ```
/// ```
/// use pm_journal::{RecordedSync, Writer};
/// let point = |w: &Writer| -> RecordedSync { w.synced_point().unwrap() };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedSync {
    pub(crate) segment: usize,
    pub(crate) offset: u64,
}
pub(crate) fn header(run_id: u32, seq: u64, kind: u16, utc_ns: u64, mono_ns: u64) -> HeaderFields {
    HeaderFields {
        seq,
        kind,
        schema_ver: 1,
        run_id,
        utc_ns,
        mono_ns,
    }
}
pub struct Writer {
    pub(crate) queues: Queues,
    id: WriterId,
    _lock: File,
    file: File,
    run_id: u32,
    round: Vec<u8>,
    index: crate::records::PreparedIndex,
    last_seq: u64,
    synced_seq: u64,
    needs_sync: bool,
    end: u64,
    synced: RecordedSync,
    poisoned: bool,
    chain: Option<segmented::Chain>,
}
use JournalError::*;
type Result<T> = std::result::Result<T, JournalError>;
impl Writer {
    pub(crate) fn new(
        lock: File,
        file: File,
        run_id: u32,
        last_seq: u64,
        offset: u64,
        index: crate::records::PreparedIndex,
    ) -> Self {
        Self {
            queues: Queues::default(),
            id: WriterId(IDS.fetch_add(1, Relaxed)),
            _lock: lock,
            file,
            run_id,
            round: Vec::new(),
            index,
            last_seq,
            synced_seq: last_seq,
            needs_sync: false,
            end: offset,
            synced: RecordedSync { segment: 0, offset },
            poisoned: false,
            chain: None,
        }
    }
    pub(crate) fn id(&self) -> WriterId {
        self.id
    }
    pub fn has_buffered_records(&self) -> bool {
        !self.round.is_empty()
    }
    pub fn synced_point(&self) -> Result<RecordedSync> {
        (!self.poisoned).then_some(self.synced).ok_or(Poisoned)
    }
    pub fn append(&mut self, kind: u16, utc_ns: u64, mono_ns: u64, payload: &[u8]) -> Result<u64> {
        self.synced_point()?;
        let class = append_class(kind)?;
        self.buffer(kind, class, utc_ns, mono_ns, payload)
    }
    pub fn append_prepared(
        &mut self,
        utc_ns: u64,
        mono_ns: u64,
        prepared: Prepared,
        reservation: &pm_risk::Reservation,
    ) -> Result<Pending<PlaceOrder>> {
        let payload = prepared.payload();
        self.append_prepared_payload(utc_ns, mono_ns, prepared, reservation, &payload)
    }
    pub fn append_private_prepared(
        &mut self,
        utc_ns: u64,
        mono_ns: u64,
        prepared: crate::PrivatePrepared,
        reservation: &pm_risk::Reservation,
    ) -> Result<Pending<PlaceOrder>> {
        let (prepared, receipt) = prepared.into_parts();
        self.append_prepared_payload(utc_ns, mono_ns, prepared, reservation, &receipt.payload())
    }
    fn append_prepared_payload(
        &mut self,
        utc_ns: u64,
        mono_ns: u64,
        prepared: Prepared,
        reservation: &pm_risk::Reservation,
        payload: &str,
    ) -> Result<Pending<PlaceOrder>> {
        self.synced_point()?;
        prepared.check_envelope(reservation)?;
        if self.index.ids.contains(&prepared.intent_id()) {
            return Err(DuplicateIntent);
        }
        if self.index.hashes.contains(prepared.order_hash()) {
            return Err(DuplicateHash);
        }
        let seq = self.buffer(PREPARED, Class::Fact, utc_ns, mono_ns, payload.as_bytes())?;
        self.index.hashes.insert(*prepared.order_hash());
        self.index.ids.insert(prepared.intent_id());
        Ok(Pending::buffered(
            self.id,
            seq,
            prepared.into_signed_order(),
        ))
    }
    pub fn append_cancel(
        &mut self,
        utc_ns: u64,
        mono_ns: u64,
        cancel: Cancel,
    ) -> Result<Pending<CancelOrder>> {
        self.synced_point()?;
        let seq = self.buffer(
            CANCEL,
            Class::Fact,
            utc_ns,
            mono_ns,
            cancel.payload().as_bytes(),
        )?;
        Ok(Pending::buffered(self.id, seq, cancel.into_request()))
    }
    fn buffer(
        &mut self,
        kind: u16,
        class: Class,
        utc_ns: u64,
        mono_ns: u64,
        payload: &[u8],
    ) -> Result<u64> {
        let mut seq = self.last_seq.checked_add(1).ok_or(SeqExhausted)?;
        let fields = header(self.run_id, seq, kind, utc_ns, mono_ns);
        let mut frame = Vec::new();
        encode_record(&fields, payload, &mut frame).map_err(|_| PayloadTooBig)?;
        let limit = usize::try_from(MAX_ROUND_BYTES).unwrap_or(usize::MAX);
        if self.round.len().saturating_add(frame.len()) > limit {
            return Err(RoundFull);
        }
        // Validate the complete candidate before rotation can consume a sequence
        // or publish a file. An entire buffered money round stays in one segment.
        if self.rotate_for_frame(frame.len())? {
            seq = self.last_seq.checked_add(1).ok_or(SeqExhausted)?;
            frame.clear();
            encode_record(
                &header(self.run_id, seq, kind, utc_ns, mono_ns),
                payload,
                &mut frame,
            )
            .map_err(|_| PayloadTooBig)?;
        }
        self.round.extend(frame);
        self.last_seq = seq;
        self.needs_sync |= !matches!(class, Class::Diagnostic);
        Ok(seq)
    }
    /// Transfer one money round to an I/O worker. Until finish succeeds, the
    /// original writer cannot append, rotate, or issue another send proof.
    pub fn begin_background_commit(&mut self) -> Result<BackgroundCommit> {
        self.synced_point()?;
        if self.round.is_empty() || !self.needs_sync {
            return Err(JournalError::WrongKind);
        }
        let invalid = || JournalError::Io(ErrorKind::InvalidData);
        let bytes = u64::try_from(self.round.len()).map_err(|_| invalid())?;
        let end = self.end.checked_add(bytes).ok_or_else(invalid)?;
        let file = self
            .file
            .try_clone()
            .map_err(|error| JournalError::Io(error.kind()))?;
        self.poisoned = true;
        self.needs_sync = false;
        Ok(BackgroundCommit {
            file,
            bytes: std::mem::take(&mut self.round),
            proof: Committed {
                writer: self.id,
                first_seq: self.synced_seq.saturating_add(1),
                last_seq: self.last_seq,
            },
            end,
        })
    }

    pub fn finish_background_commit(&mut self, durable: DurableRound) -> Result<Committed> {
        if !self.poisoned
            || !self.round.is_empty()
            || durable.proof.writer != self.id
            || durable.proof.first_seq != self.synced_seq.saturating_add(1)
            || durable.proof.last_seq != self.last_seq
            || durable.end <= self.end
        {
            return Err(JournalError::Poisoned);
        }
        self.end = durable.end;
        self.synced.offset = durable.end;
        self.synced_seq = self.last_seq;
        self.poisoned = false;
        Ok(durable.proof)
    }

    pub fn commit(&mut self) -> Result<Option<Committed>> {
        self.synced_point()?;
        if self.round.is_empty() {
            return Ok(None);
        }
        self.poisoned = true;
        let io_error = |e: io::Error| Io(e.kind());
        let written = self.file.write(&self.round).map_err(io_error)?;
        if written != self.round.len() {
            return Err(Io(ErrorKind::WriteZero));
        }
        let invalid = || Io(ErrorKind::InvalidData);
        let written = u64::try_from(written).map_err(|_| invalid())?;
        let end = self.end.checked_add(written).ok_or_else(invalid)?;
        let proof = if std::mem::take(&mut self.needs_sync) {
            self.file.sync_data().map_err(io_error)?;
            self.synced.offset = end;

            let previous = std::mem::replace(&mut self.synced_seq, self.last_seq);
            Some(Committed {
                writer: self.id,
                first_seq: previous.saturating_add(1),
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
#[path = "../tests/common/prepared.rs"]
mod fixtures;
#[cfg(test)]
use crate::common;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::disallowed_macros)]
mod tests {
    use super::*;
    #[test]
    fn known_offset_boundary_refuses_past_end() {
        let (d, mut w) = common::fresh("known-end");
        w.append(6, 0, 0, b"ok").unwrap();
        w.commit().unwrap();
        let p = w.synced_point().unwrap();
        drop(w);
        let path = d.0.join(crate::open::GENESIS);
        let bytes = std::fs::read(&path).unwrap();
        let end = u64::try_from(bytes.len()).unwrap();
        assert_eq!(p.offset, end);
        let open = |point| Writer::open_live(&d.0, 7, crate::LiveBound::Known(point));
        drop(open(p).unwrap());
        for (segment, offset) in [(0, end + 1), (0, u64::MAX), (1, end)] {
            assert_eq!(
                open(RecordedSync { segment, offset }).err(),
                Some(crate::OpenError::Refused {
                    segment: 0,
                    offset: end,
                    reason: pm_codec::CorruptReason::DurableDamage
                })
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }
    #[test]
    fn seq_exhausted_at_u64_max() {
        let (_dir, mut w) = common::fresh("seq-max");
        let (_other_dir, other) = common::fresh("seq-other");
        assert_ne!(w.id, other.id);
        w.last_seq = u64::MAX - 1;
        assert_eq!(w.append(6, 0, 0, b""), Ok(u64::MAX));
        assert_eq!(w.append(6, 0, 0, b""), Err(SeqExhausted));
        assert_eq!(w.last_seq, u64::MAX);
    }
    #[test]
    fn background_round_releases_one_permit_only_after_durable_proof() {
        let (dir, mut writer) = common::fresh("background-proof");
        let (prepared, reservation) = fixtures::prepared(1);
        let mut outbox = writer.outbox::<PlaceOrder>();
        let pending = writer
            .append_prepared(0, 0, prepared, &reservation)
            .unwrap();
        let sequence = pending.seq();
        outbox.queue(pending).unwrap();
        let io = writer.begin_background_commit().unwrap();
        assert_eq!(writer.synced_point(), Err(Poisoned));
        assert_eq!(writer.append(6, 0, 0, b""), Err(Poisoned));
        let durable = std::thread::spawn(move || io.persist().unwrap())
            .join()
            .unwrap();
        let proof = writer.finish_background_commit(durable).unwrap();
        assert_eq!(proof.last_seq(), sequence);
        assert_eq!(outbox.release(&proof).unwrap().len(), 1);
        assert_eq!(outbox.release(&proof).unwrap().len(), 0);
        let point = writer.synced_point().unwrap();
        drop(writer);
        drop(Writer::open_live(&dir.0, 7, crate::LiveBound::Known(point)).unwrap());
    }

    #[test]
    fn background_sync_failure_keeps_writer_fenced() {
        let (_dir, mut writer) = common::fresh("background-poison");
        writer.file = File::options().write(true).open("/dev/null").unwrap();
        writer.append(6, 0, 0, b"round").unwrap();
        assert!(matches!(
            writer.begin_background_commit().unwrap().persist(),
            Err(Io(_))
        ));
        assert_eq!(writer.synced_point(), Err(Poisoned));
        assert!(matches!(writer.commit(), Err(Poisoned)));
    }

    #[test]
    fn failed_io_poisons_writer() {
        for mode in [File::options().read(true), File::options().write(true)] {
            let (_dir, mut w) = common::fresh("poison");
            w.file = mode.open("/dev/null").unwrap();
            let synced = w.synced;
            w.append(6, 0, 0, b"").unwrap();
            assert!(matches!(w.commit(), Err(Io(_))));
            assert_eq!(w.synced, synced);
            assert_eq!(w.append(6, 0, 0, b""), Err(Poisoned));
            assert!(matches!(w.commit(), Err(Poisoned)));
            assert_eq!(w.synced_point(), Err(Poisoned));
        }
    }
    #[test]
    fn failed_io_poisons_typed_appends() {
        use super::fixtures::prepared;
        let (first, r1) = prepared(1);
        let (second, r2) = prepared(2);
        let (_dir, mut w) = common::fresh("typed-poison");
        w.file = File::options().write(true).open("/dev/null").unwrap();
        assert_eq!(w.append_prepared(0, 0, first, &r1).map(|p| p.seq()), Ok(2));
        assert!(matches!(w.commit(), Err(Io(_))));
        assert_eq!(
            w.append_prepared(0, 0, second, &r2).map(|p| p.seq()),
            Err(Poisoned)
        );
        let cancel = Cancel::new(crate::Target::OrderHash([0; 32]), None).unwrap();
        assert_eq!(
            w.append_cancel(0, 0, cancel).map(|p| p.seq()),
            Err(Poisoned)
        );
        assert!(matches!(w.commit(), Err(Poisoned)));
    }
}
