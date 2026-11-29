//! Canonical bounded chain metadata. SHA covers the complete manifest prefix.
use super::{header, require, Mode, Result, SegmentError, SEGMENT_COUNT};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};
pub(super) const MANIFEST_LIMIT: u64 = 1 << 20;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Seal {
    pub bytes: u64,
    pub last_seq: u64,
    pub hash: [u8; 32],
}
pub(super) fn segment_name(index: usize) -> Result<String> {
    crate::open::segment_name(index).ok_or(SegmentError::Invalid("segment ordinal"))
}
pub(super) fn fingerprint(path: &Path, limit: u64) -> Result<(u64, [u8; 32])> {
    let m = fs::symlink_metadata(path)?;
    require(m.is_file() && m.len() <= limit, "segment file type/size")?;
    let result = crate::backup::stream::transfer(&mut fs::File::open(path)?, &mut io::sink())?;
    require(result.0 == m.len(), "segment length changed while hashing")?;
    Ok(result)
}
pub(super) fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let m = fs::symlink_metadata(path)?;
    require(m.is_file() && m.len() <= limit, "segment file type/size")?;
    // Allocate the checked on-disk length once. Geometric read_to_end growth
    // retained extra large allocations during repeated recovery passes.
    let len = usize::try_from(m.len()).map_err(|_| SegmentError::Invalid("segment read bound"))?;
    let mut bytes = vec![0; len];
    let mut file = fs::File::open(path)?;
    file.read_exact(&mut bytes)?;
    require(
        file.read(&mut [0; 1])? == 0,
        "segment length changed while reading",
    )?;
    Ok(bytes)
}
pub(super) fn start(run: u32, seq: u64, previous: [u8; 32]) -> Result<Vec<u8>> {
    let payload = format!(
        "format_ver=1\tschema_ver=1\trun_id={run}\tfirst_seq={seq}\tprev_segment_sha256={}",
        crate::records::hex(&previous)
    );
    let mut bytes = Vec::new();
    pm_codec::encode_record(
        &header(run, seq, crate::kinds::SEGMENT_START, 0, 0),
        payload.as_bytes(),
        &mut bytes,
    )
    .map_err(|_| SegmentError::Invalid("segment start frame"))?;
    Ok(bytes)
}
pub(super) fn manifest(seals: &[Seal], mode: Mode) -> Result<Vec<u8>> {
    require(
        !seals.is_empty() && seals.len() < SEGMENT_COUNT,
        "manifest count",
    )?;
    let mut body = mode.prefix().to_owned();
    for seal in seals {
        body.push_str(&format!(
            "{}\t{}\t{}\n",
            seal.bytes,
            seal.last_seq,
            crate::records::hex(&seal.hash)
        ));
    }
    let digest = crate::records::hex(&pm_codec::sha256(body.as_bytes()));
    body.push_str(&format!("sha256\t{digest}\n"));
    Ok(body.into_bytes())
}
pub(super) fn parse_manifest(bytes: &[u8], mode: Mode) -> Result<Vec<Seal>> {
    let invalid = || SegmentError::Invalid("manifest format/hash");
    let s = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let (prefix, hash) = s
        .strip_suffix('\n')
        .and_then(|s| s.rsplit_once("sha256\t"))
        .ok_or_else(invalid)?;
    require(
        crate::records::digest(hash).map_err(|_| invalid())? == pm_codec::sha256(prefix.as_bytes()),
        "manifest checksum",
    )?;
    let rows = prefix.strip_prefix(mode.prefix()).ok_or_else(invalid)?;
    let mut seals = Vec::new();
    let mut previous = 0;
    for row in rows.lines() {
        require(
            seals.len() < SEGMENT_COUNT.saturating_sub(1),
            "manifest capacity",
        )?;
        let mut fields = row.split('\t');
        let mut next = || fields.next().ok_or_else(invalid);
        let bytes = crate::records::decimal(next()?).map_err(|_| invalid())?;
        let last_seq = crate::records::decimal(next()?).map_err(|_| invalid())?;
        let hash = crate::records::digest(next()?).map_err(|_| invalid())?;
        require(
            fields.next().is_none()
                && bytes > 0
                && bytes <= mode.file_limit(seals.len())
                && last_seq > previous,
            "manifest row",
        )?;
        previous = last_seq;
        seals.push(Seal {
            bytes,
            last_seq,
            hash,
        });
    }
    require(manifest(&seals, mode)? == bytes, "manifest canonical form")?;
    Ok(seals)
}
/// Check exact link bytes, frame CRCs, schemas and sequences. Never repairs bytes.
#[cfg(test)]
pub(super) fn inspect(bytes: &[u8], run: u32, prior: Option<&Seal>) -> Result<Seal> {
    let mut seq = prior.map_or(0, |s| s.last_seq);
    let first_seq = seq
        .checked_add(1)
        .ok_or(SegmentError::Invalid("sequence exhausted"))?;
    let first = start(run, first_seq, prior.map_or([0; 32], |s| s.hash))?;
    require(bytes.starts_with(&first), "segment start/link mismatch")?;
    let mut tail = bytes;
    let mut is_start = true;
    while !tail.is_empty() {
        let f = pm_codec::decode_at(tail, 0)
            .map_err(|_| SegmentError::Invalid("segment frame damage"))?;
        seq = seq
            .checked_add(1)
            .ok_or(SegmentError::Invalid("sequence exhausted"))?;
        require(
            f.header.seq == seq && f.header.run_id == run && f.header.schema_ver == 1,
            "segment sequence/schema",
        )?;
        if !is_start {
            super::fact(f.header.kind)?;
        }
        is_start = false;
        tail = tail
            .get(f.total_len()..)
            .ok_or(SegmentError::Invalid("segment frame length"))?;
    }
    Ok(Seal {
        bytes: u64::try_from(bytes.len()).map_err(|_| SegmentError::Invalid("segment length"))?,
        last_seq: seq,
        hash: pm_codec::sha256(bytes),
    })
}
