//! Encode PMJ1 records and borrow checksum-verified frames from caller-supplied bytes.
//! Explicit little-endian fields keep the format independent of Rust struct layout.
//! Classify ordered segments against a caller-supplied durable bound without I/O.
//! Framing errors are returned before a payload is exposed to the caller.

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

mod classify;
mod crc;
mod frame;

pub use classify::{classify, CorruptReason, SyncPoint, Verdict};
pub use crc::crc32c;
pub use frame::{
    decode_at, encode_record, DecodeError, EncodeError, Header, HeaderFields, RecordView,
    HEADER_LEN, MAGIC, MAX_PAYLOAD,
};

/// Maximum byte count of a commit round and of a recoverable zero tail.
pub const MAX_ROUND_BYTES: u64 = 4 << 20;
