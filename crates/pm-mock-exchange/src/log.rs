//! Append-only request ledger. Each line holds method, path, intent, hash and HTTP status.
use crate::Result;
use std::{fs::OpenOptions, io::Write, path::Path};

pub fn append(
    path: &Path,
    method: &str,
    target: &str,
    intent: Option<&str>,
    hash: Option<&str>,
    status: u16,
) -> Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    writeln!(
        file,
        "{method}\t{target}\t{}\t{}\t{status}",
        intent.unwrap_or("-"),
        hash.unwrap_or("-")
    )?;
    file.sync_all()?;
    Ok(())
}
