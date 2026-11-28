//! Spawn in a separate test binary, away from unit tests that close/reopen locks.
//! A spawned child may transiently inherit unrelated descriptors before exec.
#![cfg(feature = "test-crash-hook")]
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]
use pm_journal::{self, LiveBound, SegmentedWriter};
use std::{
    os::unix::process::ExitStatusExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
#[allow(dead_code)]
mod common;

fn open(dir: &common::Dir) -> SegmentedWriter {
    SegmentedWriter::open(&dir.0, 7, LiveBound::KnownOnDisk)
        .unwrap()
        .0
}
fn facts(log: &SegmentedWriter) -> Vec<Vec<u8>> {
    let mut seq = 0;
    let mut result = Vec::new();
    for index in 0..log.segment_count() {
        let bytes = log.read_segment(index).unwrap();
        let mut tail = bytes.as_slice();
        while !tail.is_empty() {
            let r = pm_codec::decode_at(tail, 0).unwrap();
            seq += 1;
            assert_eq!(r.header.seq, seq);
            if r.header.kind == 13 {
                result.push(r.payload.to_vec());
            }
            tail = &tail[r.total_len()..];
        }
    }
    result
}
#[test]
fn rotation_crash_child() {
    let Some(dir) = std::env::var_os("PM_CHAIN_TEST_DIR") else {
        return;
    };
    let (mut log, _) = SegmentedWriter::open(Path::new(&dir), 7, LiveBound::KnownOnDisk).unwrap();
    log.rotate().unwrap();
    panic!("rotation hook did not kill child");
}
#[test]
fn killed_rotations_recover_without_losing_or_duplicating_facts() {
    for previous_rotation in [false, true] {
        for stage in [
            "old-sync",
            "segment-sync",
            "segment-link",
            "manifest-sync",
            "manifest-rename",
            "manifest-directory-sync",
        ] {
            let dir = common::dir(&format!("chain-kill-{previous_rotation}-{stage}"));
            let (mut log, _) = SegmentedWriter::open(&dir.0, 7, LiveBound::Fresh).unwrap();
            log.commit(13, 0, 0, b"one").unwrap();
            if previous_rotation {
                log.rotate().unwrap();
                log.commit(13, 0, 0, b"two").unwrap();
            }
            let expected = facts(&log);
            drop(log);
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "rotation_crash_child", "--nocapture"])
                .env("PM_CHAIN_TEST_DIR", &dir.0)
                .env("PM_JOURNAL_TEST_CHAIN_CRASH_AFTER", stage)
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() > deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("kill test timeout");
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(status.signal(), Some(9), "{stage}");
            let mut log = open(&dir);
            assert_eq!(facts(&log), expected, "{stage}");
            log.commit(13, 0, 0, b"after").unwrap();
            let mut expected = expected.clone();
            expected.push(b"after".to_vec());
            drop(log);
            let log = open(&dir);
            assert_eq!(facts(&log), expected, "{stage}");
        }
    }
}
