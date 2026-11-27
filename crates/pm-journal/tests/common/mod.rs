//! The writer.rs unit tests need private Writer fields, so they cannot live in tests/.
//! They include this module with `#[path]` to share Dir and fresh with the integration
//! test and avoid duplicating helpers at the R12 line cap. Each includer must define
//! a pm_journal alias with `use crate as pm_journal` in the lib or
//! `use pm_journal::{self, ..}` in the integration test.
#![allow(clippy::unwrap_used)]
use super::pm_journal::{LiveBound::Fresh, OpenError, OpenReport, Writer};
use std::{
    fs,
    path::PathBuf,
    sync::{Condvar, Mutex},
};
static LIVE_DIRS: Mutex<usize> = Mutex::new(0);
static DIR_DROPPED: Condvar = Condvar::new();

// A fork inherits flock fds until exec. Other tests must release their LOCK fds first.
#[allow(dead_code)] // Only the journal integration test spawns children.
#[expect(
    clippy::disallowed_types,
    reason = "Re-execute a journal integration test."
)]
pub fn child_status(command: &mut std::process::Command) -> std::process::ExitStatus {
    let live = DIR_DROPPED
        .wait_while(LIVE_DIRS.lock().unwrap(), |count| *count > 1)
        .unwrap();
    assert_eq!(*live, 1, "spawning requires a live Dir");
    let status = command.status();
    drop(live);
    status.unwrap()
}

pub struct Dir(pub PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
        *LIVE_DIRS.lock().unwrap() -= 1;
        DIR_DROPPED.notify_all();
    }
}
pub fn open(dir: &Dir) -> Result<(Writer, OpenReport), OpenError> {
    Writer::open_live(&dir.0, 7, Fresh)
}
pub fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("pmj-{}-{tag}", std::process::id()));
    let mut live = LIVE_DIRS.lock().unwrap();
    fs::create_dir(&d).unwrap();
    *live += 1;
    Dir(d)
}
pub fn fresh(tag: &str) -> (Dir, Writer) {
    let dir = dir(tag);
    let writer = open(&dir).unwrap().0;
    (dir, writer)
}
