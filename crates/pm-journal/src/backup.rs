//! Publish durable, immutable cut evidence.
//! Sync the journal directory once before writing any backup file.
//! Publish with hard_link without an exists() check so a final name is never replaced.
//! On AlreadyExists, reuse a backup only for a regular file with one link and matching length and SHA-256.
//! Re-read and verify the backup before publishing the note. Call set_len only after both are durable.
use crate::open::{Cut, CutKind, OpenError};
use crate::{OperatorAck, PlacementHold};
use std::{
    fs::{self, File},
    io::{self, Cursor, ErrorKind, Read, Seek, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
pub(crate) mod stream;

pub(super) fn hex(hash: [u8; 32]) -> String {
    hash.map(|b| format!("{b:02x}")).concat()
}
fn failed(e: io::Error) -> OpenError {
    OpenError::BackupFailed(e.kind())
}
fn collision(path: &Path) -> OpenError {
    OpenError::BackupExists { path: path.into() }
}
pub(super) fn publish(
    dir: &File,
    path: &Path,
    bytes: &[u8],
    matches: impl FnOnce(&[u8]) -> bool,
) -> Result<(), OpenError> {
    publish_with(
        dir,
        path,
        |file| file.write_all(bytes),
        |path| Ok(matches(&fs::read(path).map_err(failed)?)),
    )
}
fn publish_with(
    dir: &File,
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    matches: impl FnOnce(&Path) -> Result<bool, OpenError>,
) -> Result<(), OpenError> {
    let tmp = path.with_added_extension("tmp");
    // LOCK gives this publisher exclusive ownership of its stale temporary.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        result => result.map_err(failed)?,
    }
    let mut file = File::create_new(&tmp).map_err(failed)?;
    write(&mut file)
        .and_then(|_| file.sync_data())
        .map_err(failed)?;
    match fs::hard_link(&tmp, path) {
        Ok(()) => dir.sync_all().map_err(failed)?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(failed)?;
            if !metadata.is_file() || metadata.nlink() != 1 || !matches(path)? {
                let _ = fs::remove_file(tmp);
                return Err(collision(path));
            }
            // Matching visible bytes alone do not prove that an existing file
            // was synced. Make reused evidence durable before deleting its copy.
            File::open(path)
                .and_then(|file| file.sync_data())
                .map_err(failed)?;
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
    cut_from(dir, 0, &mut Cursor::new(bytes), kind, at, len, note)
}
pub(super) fn cut_file(
    dir: &Path,
    kind: CutKind,
    at: u64,
    len: u64,
    note: &str,
) -> Result<(File, Cut), OpenError> {
    cut_segment(dir, 0, kind, at, len, note)
}
pub(crate) fn cut_segment(
    dir: &Path,
    segment: usize,
    kind: CutKind,
    at: u64,
    len: u64,
    note: &str,
) -> Result<(File, Cut), OpenError> {
    let name = crate::open::segment_name(segment).ok_or(OpenError::Io(ErrorKind::InvalidData))?;
    cut_from(
        dir,
        segment,
        &mut File::open(dir.join(name))?,
        kind,
        at,
        len,
        note,
    )
}
fn cut_from(
    dir: &Path,
    segment: usize,
    source: &mut (impl Read + Seek),
    kind: CutKind,
    at: u64,
    len: u64,
    note: &str,
) -> Result<(File, Cut), OpenError> {
    let name = crate::open::segment_name(segment)
        .ok_or(OpenError::BackupFailed(ErrorKind::InvalidData))?;
    let folder = dir.join("backup");
    match fs::create_dir(&folder) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
        result => result.map_err(failed)?,
    }
    let journal = File::open(dir).map_err(failed)?;
    journal.sync_all().map_err(failed)?;
    let parent = File::open(&folder).map_err(failed)?;
    // Operator notes cannot contain tabs. A released auto-cut at the same offset
    // needs fresh evidence, even when the damaged bytes are identical.
    let auto = note.starts_with("auto:\t");
    let mut generation = 1u64;
    let root = loop {
        let path = folder.join(format!("{name}.cut-{at}.{generation}"));
        if !auto
            || !path
                .with_added_extension("release")
                .try_exists()
                .map_err(failed)?
        {
            break path;
        }
        generation = generation
            .checked_add(1)
            .ok_or(OpenError::BackupFailed(ErrorKind::InvalidData))?;
    };
    let fingerprint = stream::transfer(source, &mut io::sink()).map_err(failed)?;
    if at.checked_add(len) != Some(fingerprint.0) {
        return Err(OpenError::BackupFailed(ErrorKind::InvalidData));
    }
    let backup_sha256 = fingerprint.1;
    let matches = |path: &Path| {
        Ok(
            stream::transfer(&mut File::open(path).map_err(failed)?, &mut io::sink())
                .map_err(failed)?
                == fingerprint,
        )
    };
    let mut backup = root.clone();
    let mut counter = 0u64;
    loop {
        let write = |file: &mut File| {
            if stream::transfer(source, file)? != fingerprint {
                return Err(ErrorKind::InvalidData.into());
            }
            Ok(())
        };
        match publish_with(&parent, &backup, write, matches) {
            Err(OpenError::BackupExists { .. }) if auto => {
                // Only a completed auto-cut owns a generation. Foreign files
                // and operator backups retain the original collision behavior.
                let evidence = if counter == 0 { "note" } else { "extra" };
                match fs::read_to_string(backup.with_added_extension(evidence)) {
                    Ok(record) if record.contains("\tnote=auto:\t") => {}
                    _ => return Err(collision(&backup)),
                }
                counter = counter
                    .checked_add(1)
                    .ok_or(OpenError::Io(ErrorKind::InvalidData))?;
                backup = root.with_added_extension(format!("again-{counter}"));
            }
            result => {
                result?;
                break;
            }
        }
    }
    if !matches(&backup)? {
        return Err(collision(&backup));
    }
    #[cfg(feature = "test-crash-hook")]
    if auto {
        crash_after("backup")?;
    }
    if auto {
        crate::held::publish_inventory(&parent, &backup, at)?;
    }
    let content = format!("backup_sha256={}\tnote={note}\n", hex(backup_sha256));
    publish(
        &parent,
        &backup.with_added_extension(if counter == 0 { "note" } else { "extra" }),
        content.as_bytes(),
        |b| b == content.as_bytes(),
    )?;
    #[cfg(feature = "test-crash-hook")]
    if auto {
        crash_after("note")?;
    }
    let file = File::options()
        .append(true)
        .open(dir.join(&name))
        .map_err(failed)?;
    file.set_len(at)
        .and_then(|_| file.sync_data())
        .and_then(|_| journal.sync_all())
        .map_err(failed)?;
    #[cfg(feature = "test-crash-hook")]
    if auto {
        crash_after("truncate")?;
    }
    Ok((
        file,
        Cut {
            kind,
            segment,
            at,
            len,
            backup,
            backup_sha256,
        },
    ))
}

// Test-only crash injection at durable boundaries. exec preserves the child's PID.
#[cfg(feature = "test-crash-hook")]
#[allow(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "Explicit SIGKILL integration-test hook"
)]
fn crash_after(step: &str) -> Result<(), OpenError> {
    if std::env::var_os("PM_JOURNAL_TEST_CRASH_AFTER").as_deref() == Some(step.as_ref()) {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new("/bin/kill")
            .args(["-KILL", &std::process::id().to_string()])
            .exec();
        return Err(err.into());
    }
    Ok(())
}

/// Return an outstanding auto-cut. Callers must hold journal ownership when
/// using a clear result to authorize placement.
pub fn query_placement_hold(dir: &Path) -> Result<Option<PlacementHold>, OpenError> {
    let entries = match fs::read_dir(dir.join("backup")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut saw_release = false;
    const INVALID: OpenError = OpenError::Io(ErrorKind::InvalidData);
    let mut current: Option<PlacementHold> = None;
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(segment) = name
            .split_once(".cut-")
            .and_then(|(base, _)| crate::open::segment_index(base))
        else {
            continue;
        };
        if !name.ends_with(".note") {
            continue;
        }
        let backup = path.with_extension("");
        let content = fs::read_to_string(&path)?;
        let (hash, note) = content
            .trim_end_matches('\n')
            .split_once("\tnote=")
            .ok_or(INVALID)?;
        let Some(fields) = note.strip_prefix("auto:\t") else {
            continue;
        };
        match fs::read_to_string(backup.with_added_extension("release")) {
            Ok(release) => {
                let (released_hash, ack) = release
                    .strip_suffix('\n')
                    .and_then(|line| line.split_once("\tnote="))
                    .ok_or(INVALID)?;
                if released_hash != hash || OperatorAck::new(ack).is_err() {
                    return Err(INVALID);
                }
                saw_release = true;
                continue;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let hash = hash
            .strip_prefix("backup_sha256=")
            .and_then(decode_hash)
            .ok_or(INVALID)?;
        let mut fields = fields.split_whitespace();
        let mut next = |prefix| {
            fields
                .next()
                .and_then(|v| v.strip_prefix(prefix))
                .ok_or(INVALID)
        };
        if !next("P1")?.is_empty() {
            return Err(INVALID);
        }
        let at = next("offset=")?.parse().map_err(|_| INVALID)?;
        let len = next("len=")?.parse().map_err(|_| INVALID)?;
        let kind = match next("kind=")? {
            "Torn" => CutKind::Torn,
            "Zero" => CutKind::Zero,
            _ => return Err(INVALID),
        };
        let last_seq = next("last_seq=")?.parse().map_err(|_| INVALID)?;
        if fields.next().is_some() {
            return Err(INVALID);
        }
        if current
            .as_ref()
            .is_none_or(|hold| (segment, at) > (hold.cut.segment, hold.cut.at))
        {
            current = Some(PlacementHold {
                cut: Cut {
                    kind,
                    segment,
                    at,
                    len,
                    backup,
                    backup_sha256: hash,
                },
                last_seq,
            });
        }
    }
    // A release publisher may have died after hard_link and before directory
    // fsync. Make visible releases durable before a caller can authorize sends.
    if saw_release {
        File::open(dir.join("backup"))?.sync_all()?;
    }
    Ok(current)
}

/// With the writer closed, journal an operator release for the identified cut.
/// A stale acknowledgment cannot release another cut.
pub fn release_placement_hold(
    dir: &Path,
    hold: &PlacementHold,
    ack: OperatorAck,
) -> Result<(), OpenError> {
    let _lock = crate::open::lock(dir)?;
    if query_placement_hold(dir)?.as_ref() != Some(hold) {
        return Err(OpenError::Io(ErrorKind::InvalidInput));
    }
    let parent = File::open(dir.join("backup"))?;
    crate::held::require_answers(dir)?;
    let content = format!(
        "backup_sha256={}\tnote={}\n",
        hex(hold.cut.backup_sha256),
        ack.note
    );
    publish(
        &parent,
        &hold.cut.backup.with_added_extension("release"),
        content.as_bytes(),
        |bytes| bytes == content.as_bytes(),
    )
}

pub(super) fn decode_hash(s: &str) -> Option<[u8; 32]> {
    if !s.is_ascii() || s.len() != 64 {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(s.as_bytes().as_chunks::<2>().0) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(bytes)
}
