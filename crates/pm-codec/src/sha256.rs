//! The workspace uses one SHA-256 implementation. Future pm-sign uses the same pinned sha2.
//! The PR that needs incremental hashing adds it.

use sha2::{Digest, Sha256};

/// Compute the one-shot digest for request_sha256 and segment hashing.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
