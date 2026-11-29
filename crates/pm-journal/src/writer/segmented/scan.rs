//! Validate a chain by frames, retaining only global Prepared identities and the
//! previous seal. Payload failures cannot hide later framing or sealed-hash damage.
use super::{
    format::{start, Seal},
    require, Mode, Result, SegmentError,
};
use crate::{records::PreparedIndex, CutKind, FrameReadError, FrameReader, OpenError};
use std::{
    fs::{self, File},
    io::{BufReader, ErrorKind},
    path::Path,
};

pub(super) struct ScanState {
    mode: Mode,
    run: u32,
    pub(super) prior: Option<Seal>,
    pub(super) prepared: PreparedIndex,
    pub(super) payload_error: Option<ErrorKind>,
}
pub(super) struct Scanned {
    pub(super) seal: Seal,
    pub(super) tail: Option<(CutKind, u64)>,
}
impl ScanState {
    pub(super) fn new(mode: Mode, run: u32) -> Self {
        Self {
            mode,
            run,
            prior: None,
            prepared: PreparedIndex::default(),
            payload_error: None,
        }
    }
    pub(super) fn file(&mut self, path: &Path, index: usize, repair: bool) -> Result<Scanned> {
        let metadata = fs::symlink_metadata(path)?;
        require(
            metadata.is_file() && metadata.len() <= self.mode.file_limit(index),
            "segment file type/size",
        )?;
        let mut reader = FrameReader::new(BufReader::with_capacity(64 * 1024, File::open(path)?));
        let mut seq = self
            .prior
            .as_ref()
            .map_or(0, |s| s.last_seq)
            .checked_add(1)
            .ok_or(SegmentError::Invalid("sequence exhausted"))?;
        let first = reader
            .next_record()
            .map_err(read_error)?
            .ok_or(SegmentError::Invalid("missing segment start"))?;
        let run = if self.mode == Mode::Orders {
            first.header.run_id
        } else {
            self.run
        };
        let expected = start(run, seq, self.prior.as_ref().map_or([0; 32], |s| s.hash))?;
        require(
            reader.frame_bytes() == expected,
            "segment start/link mismatch",
        )?;
        let mut hash = pm_codec::Sha256State::default();
        hash.update(reader.frame_bytes())
            .map_err(|_| SegmentError::Invalid("segment hash length"))?;
        let (bytes, tail) = loop {
            let at = reader.offset();
            match reader.next_record() {
                Ok(None) => {
                    require(at == metadata.len(), "segment length changed during scan")?;
                    break (at, None);
                }
                Ok(Some(frame)) => {
                    seq = seq
                        .checked_add(1)
                        .ok_or(SegmentError::Invalid("sequence exhausted"))?;
                    require(
                        frame.header.seq == seq
                            && frame.header.schema_ver == 1
                            && (self.mode == Mode::Orders || frame.header.run_id == self.run),
                        "segment sequence/schema",
                    )?;
                    self.mode.record(frame.header.kind)?;
                    if self.mode == Mode::Orders && self.payload_error.is_none() {
                        self.payload_error = self.prepared.observe(frame).err();
                    }
                    hash.update(reader.frame_bytes())
                        .map_err(|_| SegmentError::Invalid("segment hash length"))?;
                }
                Err(FrameReadError::Frame(error)) if repair => {
                    let len = metadata
                        .len()
                        .checked_sub(at)
                        .ok_or(SegmentError::Invalid("segment tail length"))?;
                    let mut file = reader.into_inner().into_inner();
                    let kind =
                        crate::open::file_tail(&mut file, at, len, error)?.map_err(|reason| {
                            OpenError::Refused {
                                segment: index,
                                offset: at,
                                reason,
                            }
                        })?;
                    break (at, Some((kind, len)));
                }
                Err(error) => return Err(read_error(error)),
            }
        };
        let seal = Seal {
            bytes,
            last_seq: seq,
            hash: hash.digest(),
        };
        self.prior = Some(seal.clone());
        Ok(Scanned { seal, tail })
    }
}
fn read_error(error: FrameReadError) -> SegmentError {
    match error {
        FrameReadError::Io(kind) => SegmentError::Io(kind),
        _ => SegmentError::Invalid("segment frame damage"),
    }
}
