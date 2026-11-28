//! Durable tab-separated request ledger.
use crate::Result;
use std::{fs::OpenOptions, io::Write, path::Path};

pub fn attempt(path: &Path, method: &str, target: &str, intent: Option<&str>) -> Result<()> {
    append(
        path,
        format!("ATTEMPT\t{method}\t{target}\t{}\n", intent.unwrap_or("-")),
    )
}

pub fn outcome(
    path: &Path,
    method: &str,
    target: &str,
    intent: Option<&str>,
    hash: Option<&str>,
    status: u16,
    dropped: bool,
) -> Result<()> {
    let event = if dropped { "DROPPED" } else { "OUTCOME" };
    append(
        path,
        format!(
            "{event}\t{method}\t{target}\t{}\t{}\t{status}\n",
            intent.unwrap_or("-"),
            hash.unwrap_or("-")
        ),
    )
}

fn append(path: &Path, line: String) -> Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    // Darwin checks RLIMIT_FSIZE against the descriptor offset before applying
    // O_APPEND. Start at EOF so file-size failure injection also works there.
    // O_APPEND still determines the actual write position; the venue has one writer.
    #[cfg(target_os = "macos")]
    std::io::Seek::seek(&mut file, std::io::SeekFrom::End(0))?;
    file.write_all(line.as_bytes())?;
    file.sync_all()?;
    Ok(())
}
