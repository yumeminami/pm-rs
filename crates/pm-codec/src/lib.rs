//! Pure core owns PMJ1 framing, CRC32C, payload encoding and corruption classification.
//! Check lengths before borrowing bytes and report malformed frames to the caller.
//! Classification must never modify a segment or consult the filesystem.
//! A hand-written codec fixes the wire layout independently of Rust struct layout.
//!
//! M0 skeleton: implementation arrives in the PRs listed in DESIGN.md / LOG_FORMAT.md

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

mod sha256;
pub use sha256::sha256;
