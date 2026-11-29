//! One owner, one bounded unsynced batch, existing durable fact segmentation.
use crate::{format::*, require, Result};
use pm_journal::{LiveBound, SegmentedWriter};
use std::{
    path::Path,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const PREFIX: &[u8] = b"{\"recorder_version\":1,\"records\":[";
const SUFFIX: &[u8] = b"]}";
pub fn wall_ns() -> Result<u64> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
    )?)
}
pub fn elapsed_ns(origin: Instant, at: Instant) -> Result<u64> {
    Ok(u64::try_from(
        at.checked_duration_since(origin)
            .ok_or("receipt before run")?
            .as_nanos(),
    )?)
}
pub struct Log {
    writer: SegmentedWriter,
    buffer: Vec<u8>,
    count: usize,
    ordinal: u64,
    pub origin: Instant,
    flushed: Instant,
    last_wall: u64,
    last_mono: u64,
    max_bytes: u64,
}
impl Log {
    pub fn open(dir: &Path, max_bytes: u64, origin: Instant) -> Result<Self> {
        let (writer, _) = SegmentedWriter::open(dir, RUN_ID, LiveBound::Fresh)?;
        Ok(Self {
            writer,
            buffer: PREFIX.to_vec(),
            count: 0,
            ordinal: 0,
            origin,
            flushed: Instant::now(),
            last_wall: 0,
            last_mono: 0,
            max_bytes,
        })
    }
    pub fn push(&mut self, record: Record) -> Result<()> {
        let ordinal = self
            .ordinal
            .checked_add(1)
            .ok_or("capture ordinal exhausted")?;
        let observed_ns = wall_ns()?;
        let observed_mono_ns = elapsed_ns(self.origin, Instant::now())?;
        let entry = Entry {
            ordinal,
            observed_ns,
            observed_mono_ns,
            record,
        };
        let bytes = serde_json::to_vec(&entry)?;
        let limit = usize::try_from(pm_codec::MAX_PAYLOAD)?;
        require(
            PREFIX
                .len()
                .saturating_add(bytes.len())
                .saturating_add(SUFFIX.len())
                <= limit,
            "capture entry bound",
        )?;
        if self.count >= MAX_BATCH_RECORDS
            || self
                .buffer
                .len()
                .saturating_add(bytes.len())
                .saturating_add(3)
                > limit
        {
            self.flush()?;
        }
        if self.count != 0 {
            self.buffer.push(b',');
        }
        self.buffer.extend(bytes);
        self.count = self.count.checked_add(1).ok_or("batch count")?;
        self.ordinal = ordinal;
        self.last_wall = observed_ns;
        self.last_mono = observed_mono_ns;
        if self.flushed.elapsed().as_millis() >= 100 {
            self.flush()?;
        }
        Ok(())
    }
    pub fn tick(&mut self) -> Result<()> {
        if self.flushed.elapsed().as_millis() >= 100 {
            self.flush()?;
        }
        Ok(())
    }
    pub fn flush(&mut self) -> Result<()> {
        if self.count == 0 {
            return Ok(());
        }
        // Reserve room for segment headers/manifest. A refusal retains the
        // unsynced memory and exits; it cannot publish a false completion record.
        let end = self
            .writer
            .byte_len()?
            .checked_add(u64::try_from(self.buffer.len().saturating_add(2048))?)
            .ok_or("capture byte overflow")?;
        require(end <= self.max_bytes, "capture byte limit")?;
        self.buffer.extend(SUFFIX);
        self.writer
            .commit(KIND, self.last_wall, self.last_mono, &self.buffer)?;
        self.buffer.clear();
        self.buffer.extend(PREFIX);
        self.count = 0;
        self.flushed = Instant::now();
        Ok(())
    }
    pub fn nearing_limit(&self) -> Result<bool> {
        // Leave two payloads for the pending batch, retirement and footer. Once
        // reached, queued deliveries are counted as discarded in End, not written
        // past the cap or silently asserted to have been captured.
        Ok(self
            .writer
            .byte_len()?
            .saturating_add(u64::try_from(self.buffer.len())?)
            >= self.max_bytes.saturating_sub(2 * 1024 * 1024))
    }
}
