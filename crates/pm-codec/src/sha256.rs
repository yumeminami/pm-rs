//! One pinned RustCrypto implementation for whole buffers and bounded streams.

use sha2::{Digest, Sha256};

/// Compute the one-shot digest for request_sha256 and segment hashing.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HashLength;

/// Incremental hashing without retaining input bytes. The total bit length must
/// fit SHA-256's 64-bit length field; a rejected update leaves the state intact.
#[derive(Clone)]
pub struct Sha256State {
    inner: Sha256,
    bytes: u64,
}
impl Default for Sha256State {
    fn default() -> Self {
        Self {
            inner: Sha256::new(),
            bytes: 0,
        }
    }
}
impl Sha256State {
    pub fn update(&mut self, bytes: &[u8]) -> Result<(), HashLength> {
        let next = self
            .bytes
            .checked_add(u64::try_from(bytes.len()).map_err(|_| HashLength)?)
            .filter(|n| *n <= u64::MAX / 8)
            .ok_or(HashLength)?;
        self.inner.update(bytes);
        self.bytes = next;
        Ok(())
    }
    pub fn digest(&self) -> [u8; 32] {
        self.inner.clone().finalize().into()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
    #![allow(clippy::disallowed_macros, reason = "Unit assertions")]
    use super::*;
    #[test]
    #[allow(clippy::disallowed_methods, reason = "Nonzero test chunk widths")]
    fn incremental_boundaries_and_forked_states_match_whole_input() {
        let bytes = [b'a'; 1025];
        for width in [1, 3, 55, 56, 63, 64, 65, 512, 1025] {
            let mut h = Sha256State::default();
            for chunk in bytes.chunks(width) {
                h.update(chunk).unwrap();
            }
            assert_eq!(h.digest(), sha256(&bytes));
            let mut fork = h.clone();
            fork.update(b"b").unwrap();
            assert_eq!(h.digest(), sha256(&bytes));
            assert_ne!(fork.digest(), h.digest());
        }
        let mut h = Sha256State::default();
        assert_eq!(h.digest(), sha256(b""));
        h.update(b"a").unwrap();
        h.update(b"bc").unwrap();
        assert_eq!(h.digest(), sha256(b"abc"));
    }
    #[test]
    fn excessive_bit_length_is_atomic() {
        let mut h = Sha256State {
            bytes: u64::MAX / 8,
            ..Default::default()
        };
        let before = h.digest();
        assert_eq!(h.update(b"x"), Err(HashLength));
        assert_eq!(h.digest(), before);
        assert_eq!(h.bytes, u64::MAX / 8);
        assert_eq!(h.update(b""), Ok(()));
    }
}
