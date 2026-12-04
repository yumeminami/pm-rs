//! Encode PMJ1 records and borrow checksum-verified frames from caller-supplied bytes.
//! Explicit little-endian fields keep the format independent of Rust struct layout.
//! Oversized payloads return `EncodeError::PayloadTooBig` and leave the output buffer untouched.
//! Decode returns the first error in order: `Short` (header), `BadMagic`, `LenTooBig`,
//! `Short` (payload), then `BadCrc`.
//! Classify ordered segments against a caller-supplied durable bound without I/O.

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

mod classify;
mod crc;
mod frame;
mod sha256;

pub use classify::{classify, CorruptReason, DurableBound, SyncPoint, Verdict};
pub use crc::crc32c;
pub use frame::{
    decode_at, encode_record, header_len_at, DecodeError, EncodeError, Header, HeaderFields,
    RecordView, HEADER_LEN, MAGIC, MAX_PAYLOAD,
};
pub use sha256::{sha256, HashLength, Sha256State};

/// Hash a UTF-8 seed for compatibility with Python's version-2 random seeding.
pub fn sha512(bytes: &[u8]) -> [u8; 64] {
    use sha2::{Digest, Sha512};
    Sha512::digest(bytes).into()
}

/// Maximum byte count of a commit round and of a recoverable zero tail.
pub const MAX_ROUND_BYTES: u64 = 4 << 20;
