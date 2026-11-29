//! Replay opens one file at a time while borrowing the writer's chain ownership.
//! A sealed hash mismatch is reported before advancing to the next segment.
use super::{format::segment_name, Chain};
use std::{
    fs::{self, File},
    io::{self, BufReader, ErrorKind, Read},
};

pub struct OrderRead<'a> {
    chain: &'a Chain,
    active_len: u64,
    index: usize,
    current: Option<BufReader<File>>,
    bytes: u64,
    hash: pm_codec::Sha256State,
    failed: bool,
}
impl<'a> OrderRead<'a> {
    pub(super) fn new(chain: &'a Chain, active_len: u64) -> Self {
        Self {
            chain,
            active_len,
            index: 0,
            current: None,
            bytes: 0,
            hash: pm_codec::Sha256State::default(),
            failed: false,
        }
    }
    fn expected(&self) -> u64 {
        self.chain
            .seals
            .get(self.index)
            .map_or(self.active_len, |seal| seal.bytes)
    }
    fn next(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.index >= self.chain.count() {
                return Ok(0);
            }
            if self.current.is_none() {
                let name = segment_name(self.index).map_err(|_| ErrorKind::InvalidData)?;
                let path = self.chain.dir.join(name);
                let metadata = fs::symlink_metadata(&path)?;
                if !metadata.is_file() || metadata.len() != self.expected() {
                    return Err(ErrorKind::InvalidData.into());
                }
                self.current = Some(BufReader::with_capacity(64 * 1024, File::open(path)?));
                self.bytes = 0;
                self.hash = pm_codec::Sha256State::default();
            }
            let n = self
                .current
                .as_mut()
                .ok_or(ErrorKind::InvalidData)?
                .read(out)?;
            if n != 0 {
                self.bytes = self
                    .bytes
                    .checked_add(u64::try_from(n).map_err(|_| ErrorKind::InvalidData)?)
                    .ok_or(ErrorKind::InvalidData)?;
                if self.bytes > self.expected() {
                    return Err(ErrorKind::InvalidData.into());
                }
                if self.chain.seals.get(self.index).is_some() {
                    self.hash
                        .update(out.get(..n).ok_or(ErrorKind::InvalidData)?)
                        .map_err(|_| ErrorKind::InvalidData)?;
                }
                return Ok(n);
            }
            if self.bytes != self.expected()
                || self
                    .chain
                    .seals
                    .get(self.index)
                    .is_some_and(|seal| seal.hash != self.hash.digest())
            {
                return Err(ErrorKind::InvalidData.into());
            }
            self.current = None;
            self.index = self.index.checked_add(1).ok_or(ErrorKind::InvalidData)?;
        }
    }
}
impl Read for OrderRead<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(ErrorKind::InvalidData.into());
        }
        let result = self.next(out);
        if result
            .as_ref()
            .is_err_and(|error| error.kind() != ErrorKind::Interrupted)
        {
            self.failed = true;
        }
        result
    }
}
