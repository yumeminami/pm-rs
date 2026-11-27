//! Shared test helpers: a temp directory removed on drop and a fresh live open.
#![allow(clippy::unwrap_used)]
use super::pm_journal::{LiveBound::Fresh, OpenError, OpenReport, Writer};
use std::{fs, path::PathBuf};
pub struct Dir(pub PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
pub fn open(dir: &Dir) -> Result<(Writer, OpenReport), OpenError> {
    Writer::open_live(&dir.0, 7, Fresh)
}
pub fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("pmj-{}-{tag}", std::process::id()));
    fs::create_dir(&d).unwrap();
    Dir(d)
}
pub fn fresh(tag: &str) -> (Dir, Writer) {
    let dir = dir(tag);
    let writer = open(&dir).unwrap().0;
    (dir, writer)
}
