//! Publish a synced genesis with a hard link to avoid exposing a partial frame.
//! A torn write and a damaged length field can both look short. Preserve the whole segment.
//! [etcd WAL Repair](https://github.com/etcd-io/etcd/blob/v3.5.17/server/wal/repair.go)
//! repairs unexpected EOF only in the last segment. Earlier-segment damage is fatal.
//! [SQLite WAL recovery](https://sqlite.org/fileformat2.html#walformat) ignores an
//! incomplete final frame. A complete frame that fails its checksum is invalid;
//! KnownOnDisk refuses it.
use crate::{backup::cut, kinds::SEGMENT_START, writer::header, RecordedSync, Writer};
use pm_codec::{
    classify, decode_at, encode_record, CorruptReason, DurableBound, SyncPoint, Verdict,
};
use std::fs::{self, File, TryLockError};
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
pub(crate) const GENESIS: &str = "seg-00000000000000000001.pmj";
const GENESIS_TMP: &str = "seg-00000000000000000001.pmj.tmp";

pub(crate) fn segment_name(index: usize) -> Option<String> {
    Some(format!("seg-{:020}.pmj", index.checked_add(1)?))
}
pub(crate) fn segment_index(name: &str) -> Option<usize> {
    let ordinal: usize = name
        .strip_prefix("seg-")?
        .strip_suffix(".pmj")?
        .parse()
        .ok()?;
    let index = ordinal.checked_sub(1)?;
    (segment_name(index)?.as_str() == name).then_some(index)
}

/// Known uses the in-process RecordedSync. Slice A specifies an argument-free
/// KnownOnDisk bound for clean cross-process reopen.
///
/// live_bound_default
/// ```compile_fail,E0599
/// use pm_journal::LiveBound;
/// let _ = LiveBound::default();
/// ```
/// ```
/// use pm_journal::LiveBound;
/// let _ = (LiveBound::Fresh, LiveBound::KnownOnDisk);
/// ```
/// durable_bound_default
/// ```compile_fail,E0599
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
/// ```compile_fail,E0308
/// use pm_journal::Writer;
/// let f = |dir| Writer::open_live(dir, 1, pm_codec::DurableBound::UnknownOperatorAcked);
/// ```
/// ```
/// use pm_journal::Writer;
/// let f = |dir| Writer::open_live(dir, 1, pm_journal::LiveBound::Fresh);
/// ```
/// live_open_rejects_fabricated_known
/// ```compile_fail,E0308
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
    KnownOnDisk,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutKind {
    Torn,
    Zero,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cut {
    pub kind: CutKind,
    pub segment: usize,
    pub at: u64,
    pub len: u64,
    pub backup: PathBuf,
    pub backup_sha256: [u8; 32],
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacementHold {
    pub cut: Cut,
    pub last_seq: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DroppedTorn {
    pub at: u64,
    pub len: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub struct OpenReport {
    pub placement_hold: Option<PlacementHold>,
    pub dropped_torn: Option<DroppedTorn>,
    pub cut: Option<Cut>,
    pub last_seq: Option<u64>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    Locked,
    UnknownHeld,
    Io(ErrorKind),
    Refused {
        segment: usize,
        offset: u64,
        reason: CorruptReason,
    },
    MultiSegment,
    TailNeedsRecovery {
        kind: CutKind,
        segment: usize,
        at: u64,
        len: u64,
    },
    NonGenesisSegment,
    UnknownEntry(String),
    BackupExists {
        path: PathBuf,
    },
    BackupFailed(ErrorKind),
    EmptyOperatorNote,
    BadOperatorNote,
}
impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BackupExists { path } if path.extension().is_some_and(|e| e == "note") => write!(f, "{}: holds a different note; retry with the original note (the exact text stored there)", path.display()),
            Self::BackupExists { path } => write!(f, "{}: exists with different bytes", path.display()),
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for OpenError {}
impl From<io::Error> for OpenError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
/// operator_ack_literal
/// ```compile_fail,E0639
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck { note: "x".into() };
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_default
/// ```compile_fail,E0599
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck::default();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_from_str
/// ```compile_fail,E0277
/// use pm_journal::OperatorAck;
/// let _ = "x".parse::<OperatorAck>();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_clone
/// ```compile_fail,E0599
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck::new("x").unwrap().clone();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_private_note
/// ```compile_fail,E0616
/// use pm_journal::OperatorAck;
/// let _ = OperatorAck::new("x").unwrap().note;
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
/// operator_ack_no_from
/// ```compile_fail,E0277
/// use pm_journal::OperatorAck;
/// let _: OperatorAck = "x".into();
/// ```
/// ```
/// use pm_journal::OperatorAck;
/// assert!(OperatorAck::new("x").is_ok());
/// ```
#[non_exhaustive]
#[derive(Debug)]
pub struct OperatorAck {
    pub(crate) note: String,
}
impl OperatorAck {
    /// Accepts a nonblank, control-free note of at most 512 bytes.
    pub fn new(note: &str) -> Result<Self, OpenError> {
        if note.trim().is_empty() {
            return Err(OpenError::EmptyOperatorNote);
        }
        if note.chars().any(char::is_control) || note.len() > 512 {
            return Err(OpenError::BadOperatorNote);
        }
        Ok(Self { note: note.into() })
    }
}

fn genesis_payload(run_id: u32) -> String {
    format!(
        "format_ver=1\tschema_ver=1\trun_id={run_id}\tfirst_seq=1\tprev_segment_sha256={:064}",
        0
    )
}
fn create(dir: &Path, run_id: u32) -> io::Result<u64> {
    let tmp = dir.join(GENESIS_TMP);
    let payload = genesis_payload(run_id);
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
pub(crate) fn lock(dir: &Path) -> Result<File, OpenError> {
    let path = dir.join("LOCK");
    match fs::symlink_metadata(&path) {
        Ok(m) if !m.is_file() => return Err(OpenError::UnknownEntry("LOCK".into())),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let lock = File::options().append(true).create(true).open(path)?;
    lock.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => OpenError::Locked,
        TryLockError::Error(e) => e.into(),
    })?;
    Ok(lock)
}
impl Writer {
    pub fn open_acknowledged(dir: &Path, run_id: u32, ack: OperatorAck) -> OpenResult {
        reopen(
            dir,
            lock(dir)?,
            run_id,
            DurableBound::UnknownOperatorAcked,
            Some(ack),
        )
    }
    pub fn open_live(dir: &Path, run_id: u32, bound: LiveBound) -> OpenResult {
        let lock = lock(dir)?;
        match bound {
            LiveBound::Known(point) => {
                return reopen(
                    dir,
                    lock,
                    run_id,
                    DurableBound::Known(SyncPoint {
                        segment: point.segment,
                        offset: point.offset,
                    }),
                    None,
                );
            }
            LiveBound::KnownOnDisk => {
                return reopen_on_disk(dir, lock, run_id);
            }
            LiveBound::Fresh => {}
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
        let writer = Self::new(lock, file, run_id, 1, end, Default::default());
        Ok((
            writer,
            OpenReport {
                last_seq: Some(1),
                dropped_torn: None,
                cut: None,
                placement_hold: None,
            },
        ))
    }
}
fn segment_path(dir: &Path) -> Result<(PathBuf, Vec<PathBuf>), OpenError> {
    let (mut finals, mut temps) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ty = entry.file_type()?;
        if (name == "LOCK" && ty.is_file())
            || ((name == "backup" || name == "evidence") && ty.is_dir())
        {
            continue;
        }
        let base = name.strip_suffix(".tmp").unwrap_or(&name);
        let digits = base
            .strip_prefix("seg-")
            .and_then(|s| s.strip_suffix(".pmj"));
        if !ty.is_file()
            || !digits.is_some_and(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(OpenError::UnknownEntry(name.into_owned()));
        }
        if base == name {
            finals.push(entry.path());
        } else {
            temps.push(entry.path());
        }
    }
    let path = match finals.as_slice() {
        [] => {
            return Err(OpenError::Refused {
                segment: 0,
                offset: 0,
                reason: CorruptReason::DurableDamage,
            })
        }
        [path] if *path == dir.join(GENESIS) => path.clone(),
        [_] => return Err(OpenError::NonGenesisSegment),
        _ => return Err(OpenError::MultiSegment),
    };
    Ok((path, temps))
}
fn check_genesis(record: pm_codec::RecordView<'_>) -> Result<(), OpenError> {
    if record.header.seq != 1
        || record.header.kind != SEGMENT_START
        || record.payload != genesis_payload(record.header.run_id).as_bytes()
    {
        return Err(OpenError::NonGenesisSegment);
    }
    Ok(())
}
fn segment(dir: &Path) -> Result<(Vec<u8>, Vec<PathBuf>), OpenError> {
    let (path, temps) = segment_path(dir)?;
    let bytes = fs::read(path)?;
    check_genesis(decode_at(&bytes, 0).map_err(|_| OpenError::NonGenesisSegment)?)?;
    Ok((bytes, temps))
}
fn clean_temps(dir: &Path, temps: Vec<PathBuf>) -> Result<(), OpenError> {
    if !temps.is_empty() {
        for path in temps {
            fs::remove_file(path)?;
        }
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}
// Called only on the suffix starting at the first undecodable frame boundary.
fn decide_tail(tail: &[u8], error: pm_codec::DecodeError) -> Result<CutKind, CorruptReason> {
    let kind = if tail.iter().all(|&b| b == 0) {
        if u64::try_from(tail.len()).unwrap_or(u64::MAX) > pm_codec::MAX_ROUND_BYTES {
            return Err(CorruptReason::TailTooLong);
        }
        CutKind::Zero
    } else if error == pm_codec::DecodeError::Short
        && (tail.starts_with(&pm_codec::MAGIC) || pm_codec::MAGIC.starts_with(tail))
    {
        CutKind::Torn
    } else {
        return Err(CorruptReason::DurableDamage);
    };
    if tail
        .iter()
        .enumerate()
        .skip(1)
        .any(|(i, &b)| b == b'P' && decode_at(tail, i).is_ok())
    {
        return Err(CorruptReason::DurableDamage);
    }
    Ok(kind)
}
pub(crate) fn reopen_on_disk(dir: &Path, lock: File, run_id: u32) -> OpenResult {
    use crate::{FrameReadError, FrameReader};
    let (path, temps) = segment_path(dir)?;
    let mut reader = FrameReader::new(BufReader::with_capacity(64 * 1024, File::open(path)?));
    let genesis = reader
        .next_record()
        .map_err(|error| match error {
            FrameReadError::Io(kind) => OpenError::Io(kind),
            _ => OpenError::NonGenesisSegment,
        })?
        .ok_or(OpenError::NonGenesisSegment)?;
    check_genesis(genesis)?;
    clean_temps(dir, temps)?;
    let mut seq = 1u64;
    let mut index = crate::records::PreparedIndex::default();
    let mut index_error = None;
    let (at, decision) = loop {
        let at = reader.offset();
        let reason = match reader.next_record() {
            Ok(None) => break (at, None),
            Ok(Some(frame)) if seq.checked_add(1) == Some(frame.header.seq) => {
                seq = frame.header.seq;
                // Previously framing was scanned before payloads. Do not let an
                // invalid Prepared hide a later CRC failure or sequence gap.
                if index_error.is_none() {
                    index_error = index.observe(frame).err();
                }
                continue;
            }
            Ok(Some(_)) => CorruptReason::SeqGap,
            Err(FrameReadError::Frame(error)) => {
                let mut file = reader.into_inner().into_inner();
                let len = file
                    .metadata()?
                    .len()
                    .checked_sub(at)
                    .ok_or(OpenError::Io(ErrorKind::InvalidData))?;
                match file_tail(&mut file, at, len, error)? {
                    Ok(kind) => break (at, Some((kind, len))),
                    Err(reason) => reason,
                }
            }
            Err(FrameReadError::Io(kind)) => return Err(OpenError::Io(kind)),
            Err(FrameReadError::Failed) => return Err(OpenError::Io(ErrorKind::InvalidData)),
        };
        return Err(OpenError::Refused {
            segment: 0,
            offset: at,
            reason,
        });
    };
    if let Some(error) = index_error {
        return Err(OpenError::Io(error));
    }
    let (file, dropped_torn, new_cut) = if let Some((kind, len)) = decision {
        let note = format!("auto:\tP1 offset={at} len={len} kind={kind:?} last_seq={seq}");
        let (file, cut) = crate::backup::cut_file(dir, kind, at, len, &note)?;
        (file, Some(DroppedTorn { at, len }), Some(cut))
    } else {
        let file = File::options().append(true).open(dir.join(GENESIS))?;
        file.sync_data()?;
        File::open(dir)?.sync_all()?;
        (file, None, None)
    };
    let placement_hold = crate::query_placement_hold(dir)?;
    crate::held::extend_index(dir, &mut index)?;
    if let Some((cut, last_seq)) = new_cut
        .as_ref()
        .map(|cut| (cut, seq))
        .or_else(|| placement_hold.as_ref().map(|h| (&h.cut, h.last_seq)))
    {
        eprintln!(
            "pm-journal: P1 auto-cut offset={} len={} kind={:?} last_seq={last_seq}",
            cut.at, cut.len, cut.kind
        );
    }
    Ok((
        Writer::new(lock, file, run_id, seq, at, index),
        OpenReport {
            last_seq: Some(seq),
            cut: new_cut.or_else(|| placement_hold.as_ref().map(|hold| hold.cut.clone())),
            placement_hold,
            dropped_torn,
        },
    ))
}
// A Short PMJ1 candidate fits within one frame. A larger suffix can only be
// an oversized zero tail or durable damage; scanning it needs no growing buffer.
pub(crate) fn file_tail(
    file: &mut File,
    at: u64,
    len: u64,
    error: pm_codec::DecodeError,
) -> Result<Result<CutKind, CorruptReason>, OpenError> {
    file.seek(SeekFrom::Start(at))?;
    if len > pm_codec::MAX_ROUND_BYTES {
        let mut scratch = [0; 64 * 1024];
        loop {
            match file.read(&mut scratch) {
                Ok(0) => return Ok(Err(CorruptReason::TailTooLong)),
                Ok(n) => {
                    if scratch.get(..n).is_none_or(|b| b.iter().any(|&v| v != 0)) {
                        return Ok(Err(CorruptReason::DurableDamage));
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }
    let tail = crate::reader::suffix(file, at)?;
    if u64::try_from(tail.len()).ok() != Some(len) {
        return Err(OpenError::Io(ErrorKind::InvalidData));
    }
    Ok(decide_tail(&tail, error))
}
fn reopen(
    dir: &Path,
    lock: File,
    run_id: u32,
    bound: DurableBound,
    ack: Option<OperatorAck>,
) -> OpenResult {
    let (bytes, temps) = segment(dir)?;
    clean_temps(dir, temps)?;
    reopen_bytes(dir, lock, run_id, bound, ack, bytes)
}
fn reopen_bytes(
    dir: &Path,
    lock: File,
    run_id: u32,
    bound: DurableBound,
    ack: Option<OperatorAck>,
    bytes: Vec<u8>,
) -> OpenResult {
    use Verdict::*;
    let (file, seq, end, cut, mut index) = match classify(&[&bytes], 1, bound) {
        Clean {
            last_seq: Some(seq),
            end,
        } => {
            let kept = usize::try_from(end)
                .ok()
                .and_then(|n| bytes.get(..n))
                .ok_or(OpenError::Io(ErrorKind::InvalidData))?;
            let index = crate::records::durable_prepared_index(kept).map_err(OpenError::Io)?;
            let file = File::options().append(true).open(dir.join(GENESIS))?;
            file.sync_data()?;
            File::open(dir)?.sync_all()?;
            (file, seq, end, None, index)
        }
        Clean { last_seq: None, .. } => return Err(OpenError::NonGenesisSegment),
        MidCorruption {
            segment,
            offset,
            reason,
        } => {
            return Err(OpenError::Refused {
                segment,
                offset,
                reason,
            })
        }
        v @ (TornTail {
            segment,
            truncate_at: at,
            tail_len: len,
        }
        | ZeroTail {
            segment,
            truncate_at: at,
            tail_len: len,
        }) => {
            let kind = if matches!(v, TornTail { .. }) {
                CutKind::Torn
            } else {
                CutKind::Zero
            };
            let Some(ack) = ack else {
                return Err(OpenError::TailNeedsRecovery {
                    kind,
                    segment,
                    at,
                    len,
                });
            };
            let prefix = usize::try_from(at)
                .ok()
                .and_then(|n| bytes.get(..n))
                .ok_or(OpenError::BackupFailed(ErrorKind::InvalidData))?;
            let Clean {
                last_seq: Some(seq),
                ..
            } = classify(&[prefix], 1, DurableBound::UnknownOperatorAcked)
            else {
                return Err(OpenError::BackupFailed(ErrorKind::InvalidData));
            };
            let index = crate::records::durable_prepared_index(prefix).map_err(OpenError::Io)?;
            let (file, cut) = cut(dir, &bytes, kind, at, len, &ack.note)?;
            (file, seq, at, Some(cut), index)
        }
    };
    let placement_hold = crate::query_placement_hold(dir)?;
    crate::held::extend_index(dir, &mut index)?;
    Ok((
        Writer::new(lock, file, run_id, seq, end, index),
        OpenReport {
            last_seq: Some(seq),
            dropped_torn: None,
            cut: cut.or_else(|| placement_hold.as_ref().map(|hold| hold.cut.clone())),
            placement_hold,
        },
    ))
}

#[cfg(test)]
#[path = "open_stream_tests.rs"]
mod stream_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(clippy::unwrap_used, clippy::disallowed_macros)]
    fn cut_zero_backs_up_whole_segment() {
        let (d, w) = crate::common::fresh("zero-cut");
        drop(w);
        let _lock = lock(&d.0).unwrap();
        let path = d.0.join(GENESIS);
        let mut bytes = fs::read(&path).unwrap();
        let at = path.metadata().unwrap().len();
        bytes.extend([0; 32]);
        fs::write(path, &bytes).unwrap();
        let (_, report) = cut(&d.0, &bytes, CutKind::Zero, at, 32, "zero").unwrap();
        assert_eq!(report.kind, CutKind::Zero);
        assert_eq!(report.len, 32);
        assert_eq!(report.at, at);
        assert_eq!(fs::read(report.backup).unwrap(), bytes);
    }
}
