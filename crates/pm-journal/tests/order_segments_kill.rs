//! Kill a separate owner at each order-chain publication/repair durability boundary.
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
use pm_journal::{self, LiveBound, Prepared, Writer};
use pm_types::PlaceOrder;
use std::{
    fs,
    io::Write,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/prepared.rs"]
mod fixtures;

fn prepared(w: &mut Writer, id: u64) -> pm_journal::Pending<PlaceOrder> {
    let (p, r) = fixtures::prepared(id);
    w.append_prepared(0, 0, p, &r).unwrap()
}
fn kill_at(dir: &Path, hook: &str, stage: &str) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "order_chain_crash_child", "--nocapture"])
        .env("PM_ORDER_CHAIN_TEST_DIR", dir)
        .env(hook, stage)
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
            panic!("{stage} timeout");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.signal(), Some(9), "{stage}");
}
#[test]
fn order_chain_crash_child() {
    let Some(dir) = std::env::var_os("PM_ORDER_CHAIN_TEST_DIR") else {
        return;
    };
    let (mut w, _) =
        Writer::open_segmented_live(Path::new(&dir), 9, LiveBound::KnownOnDisk).unwrap();
    let mut outbox = w.outbox::<PlaceOrder>();
    outbox.queue(prepared(&mut w, 10)).unwrap();
    w.commit().unwrap().unwrap();
    // The committed request is deliberately not sent before the owner dies.
    w.rotate_segment().unwrap();
    panic!("expected crash hook");
}
#[test]
fn killed_publications_retain_all_prepared_identities_without_reissuing_permits() {
    for prior in [false, true] {
        for stage in [
            "old-sync",
            "segment-sync",
            "segment-link",
            "manifest-sync",
            "manifest-rename",
            "manifest-directory-sync",
        ] {
            let d = common::dir(&format!("orders-kill-{prior}-{stage}"));
            let (mut w, _) = Writer::open_segmented_live(&d.0, 7, LiveBound::Fresh).unwrap();
            prepared(&mut w, 1);
            w.commit().unwrap();
            if prior {
                w.rotate_segment().unwrap();
            }
            drop(w);
            kill_at(&d.0, "PM_JOURNAL_TEST_CHAIN_CRASH_AFTER", stage);
            let (mut w, report) =
                Writer::open_segmented_live(&d.0, 10, LiveBound::KnownOnDisk).unwrap();
            assert!(report.placement_hold.is_none());
            for id in [1, 10] {
                let (p, r) = fixtures::prepared(id);
                assert_eq!(
                    w.append_prepared(0, 0, p, &r).err(),
                    Some(pm_journal::JournalError::DuplicateIntent)
                );
            }
            let mut reader = pm_journal::FrameReader::new(w.journal_reader().unwrap());
            let mut ids = Vec::new();
            let mut seq = 0;
            while let Some(row) = reader.next_record().unwrap() {
                seq += 1;
                assert_eq!(row.header.seq, seq);
                if row.header.kind == 3 {
                    ids.push(
                        pm_journal::decode_prepared(row.payload)
                            .unwrap()
                            .intent_id()
                            .get(),
                    );
                }
            }
            assert_eq!(ids, [1, 10]);
            drop(reader);
            w.append(6, 0, 0, b"new owner").unwrap();
            let proof = w.commit().unwrap().unwrap();
            assert!(w.outbox::<PlaceOrder>().release(&proof).unwrap().is_empty());
            w.rotate_segment().unwrap();
            drop(w);
            assert!(Writer::open_segmented_live(&d.0, 11, LiveBound::KnownOnDisk).is_ok());
        }
    }
    for stage in ["backup", "note", "truncate"] {
        let d = common::dir(&format!("orders-cut-kill-{stage}"));
        let (mut w, _) = Writer::open_segmented_live(&d.0, 7, LiveBound::Fresh).unwrap();
        prepared(&mut w, 1);
        w.commit().unwrap();
        w.rotate_segment().unwrap();
        prepared(&mut w, 2);
        w.commit().unwrap();
        drop(w);
        let path = d.0.join("seg-00000000000000000002.pmj");
        let good = fs::read(&path).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"PMJ1")
            .unwrap();
        let damaged = fs::read(&path).unwrap();
        kill_at(&d.0, "PM_JOURNAL_TEST_CRASH_AFTER", stage);
        let (mut w, report) =
            Writer::open_segmented_live(&d.0, 10, LiveBound::KnownOnDisk).unwrap();
        let cut = report.placement_hold.unwrap().cut;
        assert_eq!(cut.segment, 1);
        assert_eq!(fs::read(cut.backup).unwrap(), damaged);
        assert_eq!(fs::read(path).unwrap(), good);
        w.append(6, 0, 0, b"reconcile").unwrap();
        let proof = w.commit().unwrap().unwrap();
        assert!(w.outbox::<PlaceOrder>().release(&proof).unwrap().is_empty());
    }
}
