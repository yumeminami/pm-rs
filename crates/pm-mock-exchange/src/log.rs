//! Append-only request ledger. Each line holds method, path, intent, hash and HTTP status.
use crate::{Error, Result};
use std::path::Path;

/// Append and sync one tab-separated line. Missing intent and hash serialize as a dash.
pub fn append(
    _path: &Path,
    _method: &str,
    _target: &str,
    _intent: Option<&str>,
    _hash: Option<&str>,
    _status: u16,
) -> Result<()> {
    Err(Error::NotImplemented)
}
