//! PMJ1 framing fixes integer widths and byte order across hosts. Encoding
//! rejects oversized payloads before appending. Decoding borrows only a
//! complete, checksum-verified payload and reports the first framing error.
//! Skipping the CRC field would omit four required zero bytes from the checksum.
//! Explicit offsets avoid relying on Rust struct padding or native byte order.

use crate::crc32c;
use alloc::vec::Vec;

/// Four bytes that identify a PMJ1 record.
pub const MAGIC: [u8; 4] = *b"PMJ1";
/// Fixed header size in bytes.
pub const HEADER_LEN: usize = 44;
/// Largest permitted payload in bytes.
pub const MAX_PAYLOAD: u32 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Caller-supplied fields for one record.
pub struct HeaderFields {
    /// Journal sequence number.
    pub seq: u64,
    /// Record kind registry number.
    pub kind: u16,
    /// Payload schema version.
    pub schema_ver: u16,
    /// Identifier of the run that wrote the record.
    pub run_id: u32,
    /// UTC timestamp in nanoseconds.
    pub utc_ns: u64,
    /// Monotonic timestamp in nanoseconds.
    pub mono_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Verified fields decoded from the wire.
pub struct Header {
    /// Payload length in bytes.
    pub len: u32,
    /// Stored CRC32C digest.
    pub crc: u32,
    /// Journal sequence number.
    pub seq: u64,
    /// Record kind registry number.
    pub kind: u16,
    /// Payload schema version.
    pub schema_ver: u16,
    /// Identifier of the run that wrote the record.
    pub run_id: u32,
    /// UTC timestamp in nanoseconds.
    pub utc_ns: u64,
    /// Monotonic timestamp in nanoseconds.
    pub mono_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Reason a frame could not be appended.
pub enum EncodeError {
    /// Payload exceeds the PMJ1 length limit.
    PayloadTooBig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// First framing error at the requested offset.
pub enum DecodeError {
    /// The input ends before the complete header or payload.
    Short,
    /// The header lacks the PMJ1 signature.
    BadMagic,
    /// The declared payload exceeds the PMJ1 limit.
    LenTooBig,
    /// The checksum differs from the stored digest.
    BadCrc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// One verified record borrowing its payload from the input.
pub struct RecordView<'a> {
    /// Decoded header fields.
    pub header: Header,
    /// Borrowed payload bytes.
    pub payload: &'a [u8],
}

impl RecordView<'_> {
    /// Size of the header and payload together.
    pub fn total_len(&self) -> usize {
        HEADER_LEN.saturating_add(self.payload.len())
    }
}

fn checksum_prefix(len: u32) -> u32 {
    let crc = crc32c(0, &len.to_le_bytes());
    crc32c(crc, &[0; 4])
}

/// Append one complete frame. An oversized payload leaves the output untouched.
pub fn encode_record(
    h: &HeaderFields,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let len = u32::try_from(payload.len()).map_err(|_| EncodeError::PayloadTooBig)?;
    if len > MAX_PAYLOAD {
        return Err(EncodeError::PayloadTooBig);
    }
    let metadata: [&[u8]; 6] = [
        &h.seq.to_le_bytes(),
        &h.kind.to_le_bytes(),
        &h.schema_ver.to_le_bytes(),
        &h.run_id.to_le_bytes(),
        &h.utc_ns.to_le_bytes(),
        &h.mono_ns.to_le_bytes(),
    ];
    let state = metadata.into_iter().fold(checksum_prefix(len), crc32c);
    let crc = crc32c(state, payload);
    out.reserve(HEADER_LEN.saturating_add(payload.len()));
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    for field in metadata {
        out.extend_from_slice(field);
    }
    out.extend_from_slice(payload);
    Ok(())
}

fn field<const N: usize>(header: &[u8], off: usize) -> Result<[u8; N], DecodeError> {
    header
        .get(off..)
        .and_then(|tail| tail.first_chunk())
        .copied()
        .ok_or(DecodeError::Short)
}

/// Read the in-range declared length from a complete header, even if its payload is short.
pub fn header_len_at(buf: &[u8], off: usize) -> Option<u32> {
    let header = buf.get(off..)?.first_chunk::<HEADER_LEN>()?;
    let len = u32::from_le_bytes(*header.get(4..)?.first_chunk()?);
    (len <= MAX_PAYLOAD).then_some(len)
}

/// Borrow one complete, checksum-verified frame starting at the byte offset.
pub fn decode_at(buf: &[u8], off: usize) -> Result<RecordView<'_>, DecodeError> {
    let record = buf.get(off..).ok_or(DecodeError::Short)?;
    let raw = record.get(..HEADER_LEN).ok_or(DecodeError::Short)?;
    if field(raw, 0)? != MAGIC {
        return Err(DecodeError::BadMagic);
    }
    let len = u32::from_le_bytes(field(raw, 4)?);
    if len > MAX_PAYLOAD {
        return Err(DecodeError::LenTooBig);
    }
    let end = HEADER_LEN
        .checked_add(usize::try_from(len).map_err(|_| DecodeError::Short)?)
        .ok_or(DecodeError::Short)?;
    let payload = record.get(HEADER_LEN..end).ok_or(DecodeError::Short)?;
    let crc = u32::from_le_bytes(field(raw, 8)?);
    let covered = record.get(12..end).ok_or(DecodeError::Short)?;
    if crc != crc32c(checksum_prefix(len), covered) {
        return Err(DecodeError::BadCrc);
    }
    let header = Header {
        len,
        crc,
        seq: u64::from_le_bytes(field(raw, 12)?),
        kind: u16::from_le_bytes(field(raw, 20)?),
        schema_ver: u16::from_le_bytes(field(raw, 22)?),
        run_id: u32::from_le_bytes(field(raw, 24)?),
        utc_ns: u64::from_le_bytes(field(raw, 28)?),
        mono_ns: u64::from_le_bytes(field(raw, 36)?),
    };
    Ok(RecordView { header, payload })
}
