//! Private reference credentials stay outside source records and replay.
use crate::Result;
use pm_feeds::ReferenceCredentials;
use std::path::Path;

pub fn credentials(path: &Path, uid: u32) -> Result<ReferenceCredentials> {
    Ok(ReferenceCredentials::from_private_file(path, uid)?)
}
