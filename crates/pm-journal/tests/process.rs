//! Cross-process KnownOnDisk reopen and lock tests.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use pm_codec::decode_at;
use pm_journal::{self, OpenError::*, *};
use std::sync::Mutex;
mod common;
use common::*;
#[allow(
    dead_code,
    reason = "This binary uses only the segment name and snapshot helper."
)]
#[path = "common/reopen.rs"]
mod reopen_helpers;
use reopen_helpers::*;

// A spawning sibling can inherit another test’s LOCK until exec.
static SERIAL: Mutex<()> = Mutex::new(());

fn commit(w: &mut Writer) -> (u64, u64) {
    let p = w.commit().unwrap().unwrap();
    (p.first_seq(), p.last_seq())
}

#[expect(
    clippy::disallowed_types,
    reason = "Re-execute this integration test in a second process."
)]
fn run_child(test: &str, mode: &str, dir: &Dir) {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--no-capture"])
        .env(mode, &dir.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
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
        std::process::exit(42);
    }
    let _guard = SERIAL.lock().unwrap();
    let (d, mut w) = fresh("disk-append");
    assert_eq!(w.append(6, 0, 0, b"parent"), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    drop(w);
    run_child("known_on_disk_second_process_reopens_and_appends", MODE, &d);
    let (mut w, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(report.last_seq, Some(3));
    let bytes = std::fs::read(d.0.join(SEG)).unwrap();
    let mut payloads = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let record = decode_at(&bytes, offset).unwrap();
        if record.header.kind != 1024 {
            payloads.push(record.payload);
        }
        offset = offset.checked_add(record.total_len()).unwrap();
    }
    assert_eq!(payloads, [b"parent".as_slice(), b"child".as_slice()]);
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
        std::process::exit(42);
    }
    let _guard = SERIAL.lock().unwrap();
    let (d, w) = fresh("disk-lock");
    let before = snapshot(&d);
    run_child("known_on_disk_lock_held_by_live_process_refused", MODE, &d);
    assert_eq!(snapshot(&d), before);
    drop(w);
}
