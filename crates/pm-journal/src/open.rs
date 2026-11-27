//! Publish a synced genesis with a hard link to avoid exposing a partial frame.
use crate::{kinds::SEGMENT_START, writer::header, RecordedSync, Writer};
use pm_codec::{encode_record, CorruptReason};
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
pub(crate) const GENESIS: &str = "seg-00000000000000000001.pmj";
const GENESIS_TMP: &str = "seg-00000000000000000001.pmj.tmp";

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
/// ```compile_fail,E0599
/// use pm_journal::{Writer, LiveBound};
/// let f = |dir| Writer::open_live(dir, 1, LiveBound::UnknownOperatorAcked);
/// ```
/// ```
/// use pm_journal::{Writer, LiveBound};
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
    Io(ErrorKind),
    Refused {
        segment: usize,
        offset: u64,
        reason: CorruptReason,
    },
}
impl From<io::Error> for OpenError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
fn create(dir: &Path, run_id: u32) -> io::Result<u64> {
    let tmp = dir.join(GENESIS_TMP);
    let prev = format!("prev_segment_sha256={:064}", 0);
    let payload = format!("format_ver=1\tschema_ver=1\trun_id={run_id}\tfirst_seq=1\t{prev}");
    let header = header(run_id, 1, SEGMENT_START, 0, 0);
    let mut bytes = Vec::new();
    encode_record(&header, payload.as_bytes(), &mut bytes).map_err(|_| ErrorKind::InvalidData)?;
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
type OpenResult = Result<(Writer, OpenReport), OpenError>;
impl Writer {
    pub fn open_live(dir: &Path, run_id: u32, bound: LiveBound) -> OpenResult {
        let path = dir.join("LOCK");
        let lock = File::options().append(true).create(true).open(path)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => OpenError::Locked,
            TryLockError::Error(e) => e.into(),
        })?;
        match bound {
            LiveBound::Fresh => {}
            LiveBound::Known(_) => {
                // reopen with a recorded bound arrives in P9a2
                return Err(OpenError::Io(ErrorKind::Unsupported));
            }
        }
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            if name != "LOCK" && name != GENESIS_TMP {
                return Err(OpenError::Refused {
                    segment: 0,
                    offset: 0,
                    reason: CorruptReason::FreshNotEmpty,
                });
            }
        }
        match fs::remove_file(dir.join(GENESIS_TMP)) {
            Ok(()) => File::open(dir)?.sync_all()?,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let end = create(dir, run_id)?;
        let file = File::options().append(true).open(dir.join(GENESIS))?;
        let writer = Self::new(lock, file, run_id, 1, end);
        Ok((writer, OpenReport { last_seq: Some(1) }))
    }
}
