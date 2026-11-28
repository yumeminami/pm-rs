//! Validate every published byte before adopting an empty, linked orphan header.
//! Multi-segment damage is preserved; only the legacy single-file opener repairs.
use super::{
    format::*, require, Result, SegmentError, SegmentedWriter, SEGMENT_COUNT, SEGMENT_LIMIT,
};
use crate::{OpenReport, Writer};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

struct Inventory {
    finals: Vec<PathBuf>,
    temps: Vec<PathBuf>,
    manifest: bool,
}
fn inventory(dir: &Path) -> Result<Inventory> {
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
        if name == MANIFEST {
            v.manifest = true;
            continue;
        }
        let base = name.strip_suffix(".tmp").unwrap_or(name);
        if base != MANIFEST {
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
            *path == dir.join(MANIFEST).with_added_extension("tmp")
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
pub(super) fn open(dir: &Path, run_id: u32) -> Result<(SegmentedWriter, OpenReport)> {
    let lock = crate::open::lock(dir)?;
    let v = inventory(dir)?;
    if !v.manifest && v.finals.len() == 1 {
        // Directory ownership excludes cooperating appends; bound the legacy
        // opener without allocating another whole-file preflight buffer.
        let metadata = fs::symlink_metadata(dir.join(segment_name(0)?))?;
        require(
            metadata.is_file() && metadata.len() <= SEGMENT_LIMIT,
            "legacy segment file type/size",
        )?;
        clean_temps(dir, &v.temps)?;
        let (writer, report) = crate::open::reopen_on_disk(dir, lock, run_id)?;
        inspect(
            &read_file(&dir.join(segment_name(0)?), SEGMENT_LIMIT)?,
            run_id,
            None,
        )?;
        return Ok((
            SegmentedWriter {
                writer,
                dir: dir.into(),
                seals: Vec::new(),
            },
            report,
        ));
    }
    let mut seals = if v.manifest {
        parse_manifest(&read_file(&dir.join(MANIFEST), MANIFEST_LIMIT)?)?
    } else {
        Vec::new()
    };
    let expected = seals.len().saturating_add(1);
    require(
        v.finals.len() == expected || v.finals.len() == expected.saturating_add(1),
        "manifest segment count",
    )?;
    let orphan = v.finals.len() > expected;
    let mut prior = None;
    let mut active = None;
    for (index, path) in v.finals.iter().enumerate() {
        let bytes = read_file(path, SEGMENT_LIMIT)?;
        let observed = inspect(&bytes, run_id, prior.as_ref())?;
        if let Some(seal) = seals.get(index) {
            require(&observed == seal, "sealed segment changed")?;
        } else if index == expected && orphan {
            let previous = prior
                .as_ref()
                .ok_or(SegmentError::Invalid("orphan predecessor"))?;
            let seq = previous
                .last_seq
                .checked_add(1)
                .ok_or(SegmentError::Invalid("orphan sequence"))?;
            require(
                bytes == start(run_id, seq, previous.hash)?,
                "orphan contains facts",
            )?;
            seals.push(previous.clone());
        }
        active = Some(observed.clone());
        prior = Some(observed);
    }
    // Do not clear a legacy recovery hold merely by changing storage format.
    let placement_hold = crate::query_placement_hold(dir)?;
    require(placement_hold.is_none(), "chain recovery hold")?;
    clean_temps(dir, &v.temps)?;
    if orphan {
        super::publish_manifest(dir, &seals)?;
    }
    let active = active.ok_or(SegmentError::Invalid("missing active segment"))?;
    let file = File::options()
        .append(true)
        .open(dir.join(segment_name(seals.len())?))?;
    file.sync_data()?;
    File::open(dir)?.sync_all()?;
    let mut writer = Writer::new(
        lock,
        file,
        run_id,
        active.last_seq,
        active.bytes,
        Default::default(),
    );
    writer.synced.segment = seals.len();
    let report = OpenReport {
        placement_hold: None,
        dropped_torn: None,
        cut: None,
        last_seq: Some(active.last_seq),
    };
    Ok((
        SegmentedWriter {
            writer,
            dir: dir.into(),
            seals,
        },
        report,
    ))
}
