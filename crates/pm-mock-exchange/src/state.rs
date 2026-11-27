//! Venue-owned snapshot. Replace through a synced temporary file and sync the parent directory.
use crate::{hash::Word, Error, Order, Result};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Lifecycle status returned by the single-order endpoint.
pub enum Status {
    /// Open and visible in the list.
    Live,
    /// Canceled by its owner.
    Canceled,
    /// Fully matched.
    Matched,
    /// Reserved for the later invalid-status scenario.
    Invalid,
}

/// Persistent fields needed to reconstruct an OpenOrder.
pub struct StoredOrder {
    /// Signed integer amounts and identity.
    pub order: Order,
    /// Unsigned expiration as a decimal string.
    pub expiration: String,
    /// Owner supplied with the order.
    pub owner: String,
    /// Current lifecycle status.
    pub status: Status,
    /// Matched quantity in integer base units.
    pub size_matched: Word,
}

/// Snapshot keyed by the order digest.
pub struct State {
    /// Destination for durable replacements.
    pub path: PathBuf,
    /// Includes both live and terminal orders.
    pub orders: BTreeMap<Word, StoredOrder>,
}

impl State {
    /// Open the snapshot or initialize an empty venue.
    pub fn open(_path: &Path) -> Result<Self> {
        Err(Error::NotImplemented)
    }
    /// Durably replace the snapshot before acknowledging a mutation.
    pub fn persist(&self) -> Result<()> {
        Err(Error::NotImplemented)
    }
    /// Restore all orders from the snapshot.
    pub fn reload(&mut self) -> Result<()> {
        Err(Error::NotImplemented)
    }
}
