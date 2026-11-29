//! Validate every published byte before adopting an empty, linked orphan header.
//! Only a published order-chain active tail may be cut after all seals validate.
use super::{
    format::*, require, scan::ScanState, Chain, Mode, Result, SegmentError, SEGMENT_COUNT,
};
use crate::{DroppedTorn, OpenError, OpenReport, Writer};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

struct Inventory {
    finals: Vec<PathBuf>,
    temps: Vec<PathBuf>,
    manifest: bool,
}
fn inventory(dir: &Path, mode: Mode) -> Result<Inventory> {
    let mut v = Inventory {
        finals: Vec::new(),
        temps: Vec::new(),
        manifest: false,
    };
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or(SegmentError::Invalid("journal filename"))?;
        let ty = entry.file_type()?;
        if ((name == "backup" || name == "evidence") && ty.is_dir())
            || (name == "LOCK" && ty.is_file())
        {
            continue;
        }
        require(ty.is_file(), "nonregular chain entry")?;
        if name == mode.manifest() {
            v.manifest = true;
            continue;
        }
        let base = name.strip_suffix(".tmp").unwrap_or(name);
        if base != mode.manifest() {
            let n: usize = base
                .strip_prefix("seg-")
                .and_then(|s| s.strip_suffix(".pmj"))
                .and_then(|s| s.parse().ok())
                .ok_or(SegmentError::Invalid("unknown chain entry"))?;
            require(
                n > 0 && n <= SEGMENT_COUNT && segment_name(n.saturating_sub(1))? == base,
                "segment name",
            )?;
        }
        if base == name {
            v.finals.push(entry.path());
        } else {
            v.temps.push(entry.path());
        }
        require(
            v.finals.len() <= SEGMENT_COUNT && v.temps.len() <= 3,
            "chain directory bound",
        )?;
    }
    v.finals.sort();
    for (i, path) in v.finals.iter().enumerate() {
        require(
            *path == dir.join(segment_name(i)?),
            "missing/reordered segment",
        )?;
    }
    require(!v.finals.is_empty(), "missing chain genesis")?;
    for path in &v.temps {
        require(
            *path == dir.join(mode.manifest()).with_added_extension("tmp")
                || *path
                    == dir
                        .join(segment_name(v.finals.len())?)
                        .with_added_extension("tmp")
                || *path
                    == dir
                        .join(segment_name(v.finals.len().saturating_sub(1))?)
                        .with_added_extension("tmp"),
            "unexpected segment temporary",
        )?;
    }
    Ok(v)
}
fn clean_temps(dir: &Path, paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        fs::remove_file(path)?;
    }
    if !paths.is_empty() {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}
/// Strict inspection under the caller's shared lock. Never repairs a tail,
/// adopts an orphan, removes a temporary or publishes a manifest.
pub(super) fn inspect_facts(dir: &Path, run_id: u32) -> Result<(Chain, u64)> {
    let mode = Mode::Fact;
    let v = inventory(dir, mode)?;
    require(v.temps.is_empty(), "unfinished chain publication")?;
    let seals = if v.manifest {
        parse_manifest(
            &read_file(&dir.join(mode.manifest()), MANIFEST_LIMIT)?,
            mode,
        )?
    } else {
        Vec::new()
    };
    require(
        v.finals.len() == seals.len().saturating_add(1),
        "manifest segment count",
    )?;
    let mut state = ScanState::new(mode, run_id);
    let mut active_len = 0;
    for (index, path) in v.finals.iter().enumerate() {
        let scanned = state.file(path, index, false)?;
        if let Some(seal) = seals.get(index) {
            require(*seal == scanned.seal, "sealed segment changed")?;
        }
        active_len = scanned.seal.bytes;
    }
    Ok((
        Chain {
            dir: dir.into(),
            seals,
            mode,
        },
        active_len,
    ))
}
pub(super) fn open(dir: &Path, run_id: u32, mode: Mode) -> Result<(Writer, OpenReport)> {
    let lock = crate::open::lock(dir)?;
    let v = inventory(dir, mode)?;
    if !v.manifest && v.finals.len() == 1 {
        // Directory ownership excludes cooperating appends; bound the legacy
        // opener without allocating another whole-file preflight buffer.
        let metadata = fs::symlink_metadata(dir.join(segment_name(0)?))?;
        require(
            metadata.is_file() && metadata.len() <= mode.file_limit(0),
            "legacy segment file type/size",
        )?;
        clean_temps(dir, &v.temps)?;
        let (mut writer, report) = crate::open::reopen_on_disk(dir, lock, run_id)?;
        if mode == Mode::Fact {
            ScanState::new(mode, run_id).file(&dir.join(segment_name(0)?), 0, false)?;
        }
        writer.chain = Some(Chain {
            dir: dir.into(),
            seals: Vec::new(),
            mode,
        });
        return Ok((writer, report));
    }
    let mut seals = if v.manifest {
        parse_manifest(
            &read_file(&dir.join(mode.manifest()), MANIFEST_LIMIT)?,
            mode,
        )?
    } else {
        Vec::new()
    };
    let expected = seals.len().saturating_add(1);
    require(
        v.finals.len() == expected || v.finals.len() == expected.saturating_add(1),
        "manifest segment count",
    )?;
    let orphan = v.finals.len() > expected;
    let mut state = ScanState::new(mode, run_id);
    let mut active = None;
    let mut tail = None;
    for (index, path) in v.finals.iter().enumerate() {
        let previous = state.prior.clone();
        let repair = mode == Mode::Orders && !orphan && index == seals.len();
        let scanned = state.file(path, index, repair)?;
        let observed = scanned.seal;
        if let Some(seal) = seals.get(index) {
            require(&observed == seal, "sealed segment changed")?;
        } else if index == expected && orphan {
            let previous = previous
                .as_ref()
                .ok_or(SegmentError::Invalid("orphan predecessor"))?;
            let seq = previous
                .last_seq
                .checked_add(1)
                .ok_or(SegmentError::Invalid("orphan sequence"))?;
            require(observed.last_seq == seq, "orphan contains facts")?;
            seals.push(previous.clone());
        }
        active = Some(observed.clone());
        tail = scanned.tail;
    }
    if let Some(error) = state.payload_error {
        return Err(OpenError::Io(error).into());
    }
    // Do not clear a legacy recovery hold merely by changing storage format.
    if mode == Mode::Fact {
        require(
            crate::query_placement_hold(dir)?.is_none(),
            "chain recovery hold",
        )?;
    }
    clean_temps(dir, &v.temps)?;
    if orphan {
        super::publish_manifest(dir, &seals, mode)?;
    }
    let active = active.ok_or(SegmentError::Invalid("missing active segment"))?;
    let (file, new_cut, dropped_torn) = if let Some((kind, len)) = tail {
        let note = format!(
            "auto:\tP1 offset={} len={len} kind={kind:?} last_seq={}",
            active.bytes, active.last_seq
        );
        let (file, cut) =
            crate::backup::cut_segment(dir, seals.len(), kind, active.bytes, len, &note)?;
        (
            file,
            Some(cut),
            Some(DroppedTorn {
                at: active.bytes,
                len,
            }),
        )
    } else {
        (
            File::options()
                .append(true)
                .open(dir.join(segment_name(seals.len())?))?,
            None,
            None,
        )
    };
    file.sync_data()?;
    File::open(dir)?.sync_all()?;
    let mut writer = Writer::new(
        lock,
        file,
        run_id,
        active.last_seq,
        active.bytes,
        state.prepared,
    );
    let placement_hold = crate::query_placement_hold(dir)?;
    if mode == Mode::Orders {
        crate::held::extend_index(dir, &mut writer.index)?;
    }
    if let Some((cut, last_seq)) =
        new_cut
            .as_ref()
            .map(|cut| (cut, active.last_seq))
            .or_else(|| {
                placement_hold
                    .as_ref()
                    .map(|hold| (&hold.cut, hold.last_seq))
            })
    {
        eprintln!(
            "pm-journal: P1 auto-cut segment={} offset={} len={} kind={:?} last_seq={last_seq}",
            cut.segment, cut.at, cut.len, cut.kind
        );
    }
    writer.synced.segment = seals.len();
    let report = OpenReport {
        cut: new_cut.or_else(|| placement_hold.as_ref().map(|hold| hold.cut.clone())),
        placement_hold,
        dropped_torn,
        last_seq: Some(active.last_seq),
    };
    writer.chain = Some(Chain {
        dir: dir.into(),
        seals,
        mode,
    });
    Ok((writer, report))
}
