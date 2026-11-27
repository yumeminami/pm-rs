//! Publish durable, immutable cut evidence.
//! Sync the journal directory once before writing any backup file.
//! Publish with hard_link without an exists() check so a final name is never replaced.
//! On AlreadyExists, reuse a backup only for a regular file with one link and matching length and SHA-256.
//! Re-read and verify the backup before publishing the note. Call set_len only after both are durable.
use crate::open::{Cut, CutKind, OpenError, GENESIS};
use pm_codec::sha256;
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

fn hex(hash: [u8; 32]) -> String {
    hash.map(|b| format!("{b:02x}")).concat()
}
fn failed(e: io::Error) -> OpenError {
    OpenError::BackupFailed(e.kind())
}
fn collision(path: &Path) -> OpenError {
    OpenError::BackupExists { path: path.into() }
}
fn publish(
    dir: &File,
    path: &Path,
    bytes: &[u8],
    matches: impl FnOnce(&[u8]) -> bool,
) -> Result<(), OpenError> {
    let tmp = path.with_added_extension("tmp");
    // LOCK gives this publisher exclusive ownership of its stale temporary.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        result => result.map_err(failed)?,
    }
    let mut file = File::create_new(&tmp).map_err(failed)?;
    file.write_all(bytes)
        .and_then(|_| file.sync_data())
        .map_err(failed)?;
    match fs::hard_link(&tmp, path) {
        Ok(()) => dir.sync_all().map_err(failed)?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(failed)?;
            if !metadata.is_file()
                || metadata.nlink() != 1
                || !matches(&fs::read(path).map_err(failed)?)
            {
                let _ = fs::remove_file(tmp);
                return Err(collision(path));
            }
        }
        Err(e) => return Err(failed(e)),
    }
    fs::remove_file(tmp)
        .and_then(|_| dir.sync_all())
        .map_err(failed)
}
pub(super) fn cut(
    dir: &Path,
    bytes: &[u8],
    kind: CutKind,
    at: u64,
    len: u64,
    note: &str,
) -> Result<(File, Cut), OpenError> {
    let folder = dir.join("backup");
    match fs::create_dir(&folder) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
        result => result.map_err(failed)?,
    }
    let journal = File::open(dir).map_err(failed)?;
    journal.sync_all().map_err(failed)?;
    let parent = File::open(&folder).map_err(failed)?;
    let backup = folder.join(format!("{GENESIS}.cut-{at}.1"));
    let backup_sha256 = sha256(bytes);
    let matches = |b: &[u8]| b.len() == bytes.len() && sha256(b) == backup_sha256;
    publish(&parent, &backup, bytes, matches)?;
    if !matches(&fs::read(&backup).map_err(failed)?) {
        return Err(collision(&backup));
    }
    let content = format!("backup_sha256={}\tnote={note}\n", hex(backup_sha256));
    publish(
        &parent,
        &backup.with_added_extension("note"),
        content.as_bytes(),
        |b| b == content.as_bytes(),
    )?;
    let file = File::options()
        .append(true)
        .open(dir.join(GENESIS))
        .map_err(failed)?;
    file.set_len(at)
        .and_then(|_| file.sync_data())
        .and_then(|_| journal.sync_all())
        .map_err(failed)?;
    Ok((
        file,
        Cut {
            kind,
            segment: 0,
            at,
            len,
            backup,
            backup_sha256,
        },
    ))
}
