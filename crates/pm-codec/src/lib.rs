//! Encode PMJ1 records and borrow checksum-verified frames from caller-supplied bytes.
//! Explicit little-endian fields keep the format independent of Rust struct layout.
//! Oversized payloads return `EncodeError::PayloadTooBig` and leave the output buffer untouched.
//! Decode returns the first error in order: `Short` (header), `BadMagic`, `LenTooBig`,
//! `Short` (payload), then `BadCrc`.

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

mod crc;
mod frame;
mod sha256;

pub use crc::crc32c;
pub use frame::{
    decode_at, encode_record, DecodeError, EncodeError, Header, HeaderFields, RecordView,
    HEADER_LEN, MAGIC, MAX_PAYLOAD,
};
pub use sha256::sha256;
