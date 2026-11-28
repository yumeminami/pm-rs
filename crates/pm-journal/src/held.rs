//! Immutable inventories are scoped to the backup that supplied the Prepared.
//! A definitive receipt is published only after the OMS has adopted the order.
use crate::backup::{hex, publish};
use crate::open::GENESIS;
use crate::{decode_prepared, OpenError, Prepared};
use pm_codec::{decode_at, HEADER_LEN};
use pm_types::IntentId;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const INVALID: OpenError = OpenError::Io(ErrorKind::InvalidData);

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ReconcileAnswer {
    Adopted,
    Terminal,
    Inconclusive,
}

pub trait VenueReconcile {
    fn get(&self, order_hash: &[u8; 32]) -> ReconcileAnswer;
    /// Durably apply the observation before returning success. Must be idempotent
    /// because a crash can precede publication of the journal receipt.
    fn adopt(&self, prepared: &Prepared, answer: ReconcileAnswer) -> Result<(), OpenError>;
}

fn find_bytes(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes.iter().enumerate().find_map(|(i, b)| {
        (Some(b) == needle.first() && bytes.get(i..)?.starts_with(needle)).then_some(i)
    })
}

// A length flip can hide a complete Prepared followed by a partial frame.
// The writer ends every Prepared payload with the fixed-width signature
// digest. Recover that boundary in memory and verify the original frame CRC.
fn dropped(bytes: &[u8], at: u64) -> Result<Vec<Prepared>, OpenError> {
    let tail = bytes
        .get(usize::try_from(at).map_err(|_| INVALID)?..)
        .ok_or(INVALID)?;
    let mut orders = Vec::new();
    let mut frame = tail;
    'frames: while frame.starts_with(&pm_codec::MAGIC) {
        if let Ok(record) = decode_at(frame, 0) {
            if record.header.kind == crate::kinds::PREPARED {
                orders.push(decode_prepared(record.payload).map_err(|_| INVALID)?);
            }
            frame = frame.get(record.total_len()..).ok_or(INVALID)?;
            continue;
        }
        if frame.get(20..22) != Some(crate::kinds::PREPARED.to_le_bytes().as_slice()) {
            break;
        }
        let Some(payload) = frame.get(HEADER_LEN..) else {
            break;
        };
        // Signed order and signature are hex. No Prepared field contains 'P'.
        let limit = payload
            .len()
            .min(usize::try_from(pm_codec::MAX_PAYLOAD).map_err(|_| INVALID)?);
        let field_bytes = payload.get(..limit).ok_or(INVALID)?;
        let boundary = field_bytes.iter().position(|&b| b == b'P').unwrap_or(limit);
        let fields = field_bytes.get(..boundary).ok_or(INVALID)?;
        let marker = b"\tsig_sha256=";
        let canonical_end = find_bytes(fields, marker)
            .and_then(|n| n.checked_add(const { b"\tsig_sha256=".len() + 64 }))
            .filter(|&n| n <= boundary);
        for len in [canonical_end, Some(boundary)].into_iter().flatten() {
            let mut candidate = frame
                .get(..HEADER_LEN.saturating_add(len))
                .ok_or(INVALID)?
                .to_vec();
            *candidate
                .get_mut(4..)
                .and_then(|part| part.first_chunk_mut::<4>())
                .ok_or(INVALID)? = u32::try_from(len).map_err(|_| INVALID)?.to_le_bytes();
            if let Ok(record) = decode_at(&candidate, 0) {
                orders.push(decode_prepared(record.payload).map_err(|_| INVALID)?);
                frame = frame.get(record.total_len()..).ok_or(INVALID)?;
                continue 'frames;
            }
        }
        break;
    }
    Ok(orders)
}

fn inventory(orders: &[Prepared]) -> String {
    orders
        .iter()
        .map(|p| format!("{} {}\n", p.intent_id().get(), hex(*p.order_hash())))
        .collect()
}

pub(super) fn publish_inventory(
    parent: &File,
    backup: &Path,
    bytes: &[u8],
    at: u64,
) -> Result<(), OpenError> {
    let row = inventory(&dropped(bytes, at)?);
    publish(
        parent,
        &backup.with_added_extension("inventory"),
        row.as_bytes(),
        |b| b == row.as_bytes(),
    )
}

struct Evidence {
    backup: PathBuf,
    at: u64,
    released: bool,
    id: IntentId,
    hash: [u8; 32],
}

fn evidence(dir: &Path) -> Result<Vec<Evidence>, OpenError> {
    let folder = dir.join("backup");
    let entries = match fs::read_dir(&folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let mut rows = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let (backup, root, note) = match path.extension().and_then(|v| v.to_str()) {
            Some("note") => {
                let root = path.with_extension("");
                (root.clone(), root, path)
            }
            Some("extra") => {
                let backup = path.with_extension("");
                (backup.clone(), backup.with_extension(""), path)
            }
            // SIGKILL after backup publication, before the addendum. Its
            // original hold already exists. Include it in a release audit
            // even if the operator calls reconcile before the next reopen.
            Some(ext)
                if ext
                    .strip_prefix("again-")
                    .is_some_and(|n| n.parse::<u64>().is_ok()) =>
            {
                if path.with_added_extension("extra").try_exists()? {
                    continue;
                }
                let root = path.with_extension("");
                let note = root.with_added_extension("note");
                (path, root, note)
            }
            _ => continue,
        };
        let Some(name) = root
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix(&format!("{GENESIS}.cut-")))
        else {
            continue;
        };
        if !fs::read_to_string(&note)?.contains("\tnote=auto:\t") {
            continue;
        }
        let at = name
            .split_once('.')
            .ok_or(INVALID)?
            .0
            .parse()
            .map_err(|_| INVALID)?;
        let released = root.with_added_extension("release").try_exists()?;
        let index = backup.with_added_extension("inventory");
        let row = match fs::read_to_string(&index) {
            // Upgrade notes created before inventory was introduced, under LOCK.
            Err(e) if e.kind() == ErrorKind::NotFound => {
                publish_inventory(&File::open(&folder)?, &backup, &fs::read(&backup)?, at)?;
                fs::read_to_string(index)?
            }
            r => r?,
        };
        for line in row.lines() {
            let (id, hash) = line.split_once(' ').ok_or(INVALID)?;
            rows.push(Evidence {
                backup: backup.clone(),
                at,
                released,
                id: IntentId::new(id.parse().map_err(|_| INVALID)?).map_err(|_| INVALID)?,
                hash: crate::backup::decode_hash(hash).ok_or(INVALID)?,
            });
        }
    }
    Ok(rows)
}

pub(super) fn extend_index(
    dir: &Path,
    index: &mut crate::records::PreparedIndex,
) -> Result<(), OpenError> {
    for row in evidence(dir)? {
        index.ids.insert(row.id);
        index.hashes.insert(row.hash);
    }
    Ok(())
}

impl Evidence {
    fn receipt(&self, outcome: &str) -> PathBuf {
        self.backup.with_added_extension(format!(
            "{}.{}.{}",
            self.id.get(),
            hex(self.hash),
            outcome
        ))
    }
}

fn definitive(row: &Evidence, suffix: &str) -> Result<Option<ReconcileAnswer>, OpenError> {
    match fs::read_to_string(row.receipt(suffix)) {
        Ok(receipt) => [ReconcileAnswer::Adopted, ReconcileAnswer::Terminal]
            .into_iter()
            .find(|a| receipt == format!("{a:?} {}\n", hex(row.hash)))
            .map(Some)
            .ok_or(INVALID),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn record(
    parent: &File,
    row: &Evidence,
    suffix: &str,
    answer: ReconcileAnswer,
) -> Result<(), OpenError> {
    let receipt = format!("{answer:?} {}\n", hex(row.hash));
    publish(parent, &row.receipt(suffix), receipt.as_bytes(), |b| {
        b == receipt.as_bytes()
    })
}

pub(super) fn require_answers(dir: &Path) -> Result<(), OpenError> {
    for row in evidence(dir)?.into_iter().filter(|row| !row.released) {
        if definitive(&row, "resolved")?.is_none() {
            return Err(OpenError::UnknownHeld);
        }
    }
    Ok(())
}

pub fn reconcile_held_orders(dir: &Path, venue: &impl VenueReconcile) -> Result<(), OpenError> {
    let _lock = crate::open::lock(dir)?;
    crate::query_placement_hold(dir)?;
    let mut answers = std::collections::BTreeMap::new();
    let mut unknown = false;
    for row in evidence(dir)?.into_iter().filter(|row| !row.released) {
        if definitive(&row, "resolved")?.is_some() {
            continue;
        }
        let prepared = dropped(&fs::read(&row.backup)?, row.at)?
            .into_iter()
            .find(|p| p.intent_id() == row.id && p.order_hash() == &row.hash)
            .ok_or(INVALID)?;
        let parent = File::open(dir.join("backup"))?;
        let answer = match definitive(&row, "answer")? {
            Some(answer) => answer,
            None => {
                let answer = *answers
                    .entry(row.hash)
                    .or_insert_with(|| venue.get(&row.hash));
                if answer == ReconcileAnswer::Inconclusive {
                    record(&parent, &row, "inconclusive", answer)?;
                    unknown = true;
                    continue;
                }
                record(&parent, &row, "answer", answer)?;
                answer
            }
        };
        venue.adopt(&prepared, answer)?;
        record(&parent, &row, "resolved", answer)?;
    }
    if unknown {
        Err(OpenError::UnknownHeld)
    } else {
        Ok(())
    }
}
