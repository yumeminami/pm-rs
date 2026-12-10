//! The WAL owns the checkpoint commitment. A sidecar alone carries no authority.
use super::*;
use pm_codec::{sha256, Sha256State};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

const NAME: &str = "wvm-account-v1.cbor";
const LIMIT: usize = 64 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Anchor {
    pub live_checkpoint_version: u8,
    prefix_bytes: u64,
    prefix_sha256: [u8; 32],
    executable_sha256: [u8; 32],
    state_sha256: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Snapshot<A> {
    account: A,
    #[serde(
        default,
        skip_serializing_if = "crate::automation::wvm_plan::Recovery::is_empty"
    )]
    pending_audits: crate::automation::wvm_plan::Recovery,
    capsules: Vec<crate::history_store::CheckpointCapsule>,
}

fn hash(input: &mut impl Read) -> Result<[u8; 32]> {
    let mut state = Sha256State::default();
    let mut buf = [0u8; 32768];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(state.digest());
        }
        state
            .update(&buf[..n])
            .map_err(|_| Error::Invalid("checkpoint hash length"))?;
    }
}

fn executable() -> Result<[u8; 32]> {
    // Linux /proc/self/exe still names this inode during an in-place upgrade.
    #[cfg(target_os = "linux")]
    let path = Path::new("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let path = std::env::current_exe()?;
    hash(&mut fs::File::open(path)?)
}

struct Limited(Vec<u8>);
impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > LIMIT {
            return Err(io::Error::other("checkpoint size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn validate_boundary(account: &Account) -> Result<()> {
    require(
        account.opening.version >= 4
            && account
                .automation
                .as_ref()
                .is_some_and(|state| state.config.wvm_btc5())
            && account.runtime.as_ref().is_some_and(|r| {
                r.paused
                    && !r.cancel_all
                    && matches!(
                        r.action,
                        crate::runtime_control::Action::Shutdown
                            | crate::runtime_control::Action::CancelAllFinished
                    )
            })
            && account.execution.orders().values().all(|o| o.terminal()),
        "live checkpoint requires a drained WVM session with terminal orders",
    )
}

pub(super) fn publish(engine: &mut Engine) -> Result<()> {
    validate_boundary(&engine.account)?;
    require(
        !engine.placement_hold
            && engine.checkpoint_boundary
            && engine.wvm_auditor.as_ref().is_none_or(|a| a.pending() == 0)
            && !engine.wvm_wal_pending()
            && !engine.wvm_transport_pending(),
        "incomplete live replay boundary",
    )?;
    let snapshot = Snapshot {
        account: &engine.account,
        pending_audits: engine.checkpoint_recovery.clone(),
        capsules: engine.history.checkpoint_capsules(LIMIT)?,
    };
    let mut encoded = Limited(Vec::new());
    ciborium::into_writer(&snapshot, &mut encoded)
        .map_err(|_| Error::Invalid("encode live checkpoint"))?;
    let prefix_bytes = engine.writer.journal_bytes()?;
    let anchor = Anchor {
        live_checkpoint_version: 1,
        prefix_bytes,
        prefix_sha256: hash(&mut engine.writer.journal_reader()?)?,
        executable_sha256: executable()?,
        state_sha256: sha256(&encoded.0),
    };
    let directory = engine.directory.join("backup");
    match fs::DirBuilder::new().mode(0o700).create(&directory) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            require(
                fs::symlink_metadata(&directory)?.is_dir(),
                "live checkpoint directory",
            )?;
        }
        result => result?,
    }
    let tmp = directory.join("wvm-account-v1.tmp");
    // The engine owns the exclusive WAL lock. Unlink an unpublished predecessor.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => (),
    }
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&prefix_bytes.to_le_bytes())?;
    file.write_all(&encoded.0)?;
    file.sync_all()?;
    append(&mut engine.writer, 13, &anchor)?;
    commit(&mut engine.writer)?;
    fs::rename(tmp, directory.join(NAME))?;
    fs::File::open(&directory)?.sync_all()?;
    fs::File::open(&engine.directory)?.sync_all()?;
    Ok(())
}

type Restored<'a> = (
    Account,
    crate::history::Cache,
    crate::automation::wvm_plan::Recovery,
    pm_journal::FrameReader<pm_journal::OrderRead<'a>>,
);
pub(super) fn restore<'a>(dir: &Path, writer: &'a Writer) -> Result<Option<Restored<'a>>> {
    let path = dir.join("backup").join(NAME);
    let metadata = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    require(
        metadata.is_file() && metadata.len() <= LIMIT as u64 + 8,
        "invalid live checkpoint file",
    )?;
    let mut file = fs::File::open(path)?;
    let mut header = [0u8; 8];
    file.read_exact(&mut header)?;
    let prefix_bytes = u64::from_le_bytes(header);
    require(
        prefix_bytes < writer.journal_bytes()?,
        "checkpoint outside journal",
    )?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    require(bytes.len() <= LIMIT, "live checkpoint size")?;
    let mut stream = writer.journal_reader()?;
    let mut prefix = (&mut stream).take(prefix_bytes);
    let prefix_sha256 = hash(&mut prefix)?;
    require(prefix.limit() == 0, "short checkpoint prefix")?;
    let mut reader = pm_journal::FrameReader::new(stream);
    let anchor = loop {
        let frame = reader
            .next_record()
            .map_err(|_| Error::Invalid("checkpoint anchor frame"))?
            .ok_or(Error::Invalid("missing checkpoint anchor"))?;
        if frame.header.kind == 1024 {
            continue;
        }
        require(frame.header.kind == 13, "wrong checkpoint anchor kind")?;
        break parse::<Anchor>(frame.payload)?;
    };
    require(
        anchor.live_checkpoint_version == 1
            && anchor.prefix_bytes == prefix_bytes
            && anchor.prefix_sha256 == prefix_sha256
            && anchor.executable_sha256 == executable()?
            && anchor.state_sha256 == sha256(&bytes),
        "live checkpoint commitment mismatch",
    )?;
    let mut input = bytes.as_slice();
    let snapshot: Snapshot<Account> =
        ciborium::from_reader(&mut input).map_err(|_| Error::Invalid("decode live checkpoint"))?;
    require(input.is_empty(), "trailing live checkpoint bytes")?;
    validate_boundary(&snapshot.account)?;
    let mut history = crate::history::Cache::new(dir);
    history.install_capsules(snapshot.capsules)?;
    Ok(Some((
        snapshot.account,
        history,
        snapshot.pending_audits,
        reader,
    )))
}

/// Snapshot errors are recoverable from the authoritative WAL. A WAL error
/// must still stop the owner, just as it would for an ordinary commit.
pub(super) fn save_at_rest(engine: &mut Engine) -> Result<()> {
    let start = std::time::Instant::now();
    match publish(engine) {
        Err(error @ (Error::Journal(_) | Error::Segments(_) | Error::Open(_))) => Err(error),
        Err(error) => {
            eprintln!("live recovery checkpoint unavailable: {error}");
            Ok(())
        }
        Ok(()) => {
            eprintln!(
                "live recovery checkpoint saved in {} ms",
                start.elapsed().as_millis()
            );
            Ok(())
        }
    }
}
