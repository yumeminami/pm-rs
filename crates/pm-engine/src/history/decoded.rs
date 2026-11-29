//! Bounded conversion reuse after the store has verified current membership.
//! Complete byte equality is the only cache hit; see AUTHENTICATED_HISTORY_VALUES.md.
use super::Entry;
use crate::Result;
use std::{collections::VecDeque, sync::Arc};

const LIMIT: usize = 4 * 1024 * 1024;
const VALUES: usize = 8;
struct Value {
    bytes: Arc<Vec<u8>>,
    entry: Entry,
    hash: [u8; 32],
}
#[derive(Default)]
pub(super) struct Decoded {
    values: VecDeque<Value>,
    bytes: usize,
}
impl Decoded {
    pub fn get(&mut self, bytes: Arc<Vec<u8>>) -> Result<(Entry, [u8; 32])> {
        if let Some(value) = self
            .values
            .iter()
            .find(|v| v.bytes.as_slice() == bytes.as_slice())
        {
            return Ok((value.entry.clone(), value.hash));
        }
        let entry: Entry = serde_json::from_slice(&bytes)?;
        let hash = pm_codec::sha256(&bytes);
        self.remember(bytes, entry.clone(), hash);
        Ok((entry, hash))
    }
    pub fn remember(&mut self, bytes: Arc<Vec<u8>>, entry: Entry, hash: [u8; 32]) {
        if bytes.len() <= LIMIT {
            while self.values.len() >= VALUES || self.bytes > LIMIT.saturating_sub(bytes.len()) {
                if let Some(old) = self.values.pop_front() {
                    self.bytes = self.bytes.saturating_sub(old.bytes.len());
                } else {
                    self.bytes = 0;
                    break;
                }
            }
            self.bytes = self.bytes.saturating_add(bytes.len());
            self.values.push_back(Value { bytes, entry, hash });
        }
    }
}

#[cfg(test)]
#[path = "decoded_tests.rs"]
mod tests;
