//! Exercise cross-process lock and reopen behavior in a dedicated test binary.
//! Spawning a child can briefly inherit another thread's open lock descriptor.
//! Isolate the spawning tests so a concurrent reopen cannot spuriously see Locked.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_journal::{self, LiveBound, OpenError::Locked, Writer};
mod common;
#[path = "common/reopen.rs"]
pub mod reopen_helpers;
use common::{fresh, Dir};
use reopen_helpers::{commit, snapshot, SEG};

static PROCESS_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[expect(
    clippy::disallowed_types,
    reason = "Re-execute this integration test in a second process."
)]
fn run_child(test: &str, mode: &str, dir: &Dir) {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(mode, &dir.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "Read the child directory and exit the re-executed test process."
)]
fn known_on_disk_second_process_reopens_and_appends() {
    const MODE: &str = "PM_JOURNAL_TEST_CHILD_APPEND_DIR";
    if let Some(dir) = std::env::var_os(MODE) {
        let path = std::path::Path::new(&dir);
        let (mut w, report) = Writer::open_live(path, 7, LiveBound::KnownOnDisk).unwrap();
        assert_eq!(report.last_seq, Some(2));
        let end = path.join(SEG).metadata().unwrap().len();
        assert_eq!(
            format!("{:?}", w.synced_point().unwrap()),
            format!("RecordedSync {{ segment: 0, offset: {end} }}")
        );
        assert_eq!(w.append(6, 0, 0, b"child"), Ok(3));
        assert_eq!(commit(&mut w), (3, 3));
        std::process::exit(0);
    }
    let _guard = PROCESS_TEST.lock().unwrap();
    let (d, mut w) = fresh("disk-append");
    assert_eq!(w.append(6, 0, 0, b"parent"), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    drop(w);
    run_child("known_on_disk_second_process_reopens_and_appends", MODE, &d);
    let (mut w, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(report.last_seq, Some(3));
    assert_eq!(w.append(6, 0, 0, b"parent again"), Ok(4));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "Read the child directory and exit the re-executed test process."
)]
fn known_on_disk_lock_held_by_live_process_refused() {
    const MODE: &str = "PM_JOURNAL_TEST_CHILD_LOCK_DIR";
    if let Some(dir) = std::env::var_os(MODE) {
        let result = Writer::open_live(std::path::Path::new(&dir), 7, LiveBound::KnownOnDisk);
        assert_eq!(result.err(), Some(Locked));
        std::process::exit(0);
    }
    let _guard = PROCESS_TEST.lock().unwrap();
    let (d, w) = fresh("disk-lock");
    let before = snapshot(&d);
    run_child("known_on_disk_lock_held_by_live_process_refused", MODE, &d);
    assert_eq!(snapshot(&d), before);
    drop(w);
}
