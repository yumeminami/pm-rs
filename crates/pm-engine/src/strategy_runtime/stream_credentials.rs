//! Private reference credentials stay outside source records and replay.
use crate::{require, Result};
use pm_feeds::ReferenceCredentials;
use std::{fs, io::Read, os::unix::fs::MetadataExt, path::Path};
use zeroize::Zeroizing;

pub fn credentials(path: &Path, uid: u32) -> Result<ReferenceCredentials> {
    let before = fs::symlink_metadata(path)?;
    require(
        before.file_type().is_file()
            && before.uid() == uid
            && before.mode() & 0o077 == 0
            && before.len() <= 4096,
        "reference private credential file",
    )?;
    let file = fs::File::open(path)?;
    let after = file.metadata()?;
    require(
        after.file_type().is_file()
            && after.uid() == uid
            && after.mode() & 0o077 == 0
            && after.len() <= 4096
            && after.dev() == before.dev()
            && after.ino() == before.ino(),
        "reference credential file changed",
    )?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(4097).read_to_end(&mut bytes)?;
    Ok(ReferenceCredentials::from_json(&bytes)?)
}
