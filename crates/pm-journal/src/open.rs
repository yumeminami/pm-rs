//! Publish a synced genesis with a hard link to avoid exposing a partial frame.
use crate::{kinds::SEGMENT_START, RecordedSync, Writer};
use pm_codec::{encode_record, CorruptReason, HeaderFields};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Write},
    path::Path,
};
pub(crate) const GENESIS: &str = "seg-00000000000000000001.pmj";
const PREV: &str =
    "prev_segment_sha256=0000000000000000000000000000000000000000000000000000000000000000";
/// live_bound_default
/// ```compile_fail
/// use pm_journal::LiveBound;
/// let _ = LiveBound::default();
/// ```
/// ```
/// use pm_journal::LiveBound;
/// let _ = LiveBound::Fresh;
/// ```
/// durable_bound_default
/// ```compile_fail
/// use pm_codec::DurableBound;
/// let _ = DurableBound::default();
/// ```
/// ```
/// use pm_codec::DurableBound;
/// let _ = format!("{:?}", DurableBound::Fresh);
/// ```
/// live_open_rejects_unknown
/// ```compile_fail
/// use pm_journal::{Writer, LiveBound}; use pm_codec::DurableBound;
/// let f = |dir| Writer::open_live(dir, 1, DurableBound::UnknownOperatorAcked);
/// ```
/// ```
/// use pm_journal::{Writer, LiveBound}; use pm_codec::DurableBound;
/// let f = |dir| Writer::open_live(dir, 1, LiveBound::Fresh);
/// ```
/// live_open_rejects_fabricated_known
/// ```compile_fail
/// use pm_journal::LiveBound; use pm_codec::SyncPoint;
/// let _ = LiveBound::Known(SyncPoint { segment: 0, offset: 0 });
/// ```
/// ```
/// use pm_journal::LiveBound; use pm_codec::SyncPoint;
/// let _ = (LiveBound::Fresh, SyncPoint { segment: 0, offset: 0 });
/// ```
#[derive(Debug)]
pub enum LiveBound {
    Fresh,
    Known(RecordedSync),
}
#[derive(Debug, PartialEq, Eq)]
pub struct OpenReport {
    pub last_seq: Option<u64>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    Locked,
    Io(io::ErrorKind),
    Refused {
        segment: usize,
        offset: u64,
        reason: CorruptReason,
    },
    EmptyOperatorNote,
    BadOperatorNote,
}
impl From<io::Error> for OpenError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
/// operator_ack_literal
/// ```compile_fail
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck { note: "x".into() };
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_default
/// ```compile_fail
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck::default();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_from_str
/// ```compile_fail
/// use pm_journal::OperatorAck;
/// let _ = "x".parse::<OperatorAck>();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_clone
/// ```compile_fail
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck::new("x").unwrap().clone();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
#[non_exhaustive]
#[derive(Debug)]
pub struct OperatorAck {
    #[expect(dead_code, reason = "P9b open_acknowledged reads the note")]
    note: String,
}
impl OperatorAck {
    pub fn new(note: &str) -> Result<Self, OpenError> {
        if note.trim().is_empty() {
            return Err(OpenError::EmptyOperatorNote);
        }
        if note.contains(['\r', '\n', '\t']) {
            return Err(OpenError::BadOperatorNote);
        }
        Ok(Self { note: note.into() })
    }
}
fn create(dir: &Path, run_id: u32) -> io::Result<u64> {
    let tmp = dir.join(format!("{GENESIS}.tmp"));
    let payload = format!("format_ver=1\tschema_ver=1\trun_id={run_id}\tfirst_seq=1\t{PREV}");
    let header = HeaderFields {
        seq: 1,
        kind: SEGMENT_START,
        schema_ver: 1,
        run_id,
        utc_ns: 0,
        mono_ns: 0,
    };
    let mut bytes = Vec::new();
    encode_record(&header, payload.as_bytes(), &mut bytes)
        .map_err(|_| io::ErrorKind::InvalidData)?;
    let mut file = File::create_new(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_data()?;
    fs::hard_link(&tmp, dir.join(GENESIS))?;
    let parent = File::open(dir)?;
    parent.sync_all()?;
    fs::remove_file(tmp)?;
    parent.sync_all()?;
    Ok(file.metadata()?.len())
}
impl Writer {
    pub fn open_live(
        dir: &Path,
        run_id: u32,
        bound: LiveBound,
    ) -> Result<(Self, OpenReport), OpenError> {
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("LOCK"))?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => OpenError::Locked,
            TryLockError::Error(e) => e.into(),
        })?;
        if matches!(bound, LiveBound::Known(_)) {
            // reopen with a recorded bound arrives in P9a2
            return Err(OpenError::Io(io::ErrorKind::Unsupported));
        }
        match fs::remove_file(dir.join(format!("{GENESIS}.tmp"))) {
            Ok(()) => File::open(dir)?.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let path = dir.join(GENESIS);
        if path.try_exists()? {
            return Err(OpenError::Refused {
                segment: 0,
                offset: 0,
                reason: CorruptReason::FreshNotEmpty,
            });
        }
        let end = create(dir, run_id)?;
        let file = File::options().append(true).open(path)?;
        let writer = Self::new(lock, file, run_id, 1, end)?;
        Ok((writer, OpenReport { last_seq: Some(1) }))
    }
}
