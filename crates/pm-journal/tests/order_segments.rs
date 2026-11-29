//! Order chains retain typed authority, global identity and repair evidence.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]
use pm_codec::{encode_record, sha256, HeaderFields};
use pm_journal::{
    self, Cancel, FrameReader, JournalError as J, LiveBound, Prepared, PrivatePrepared,
    SegmentError, Target, Writer,
};
use pm_types::{CancelOrder, OrderType, PlaceOrder};
use std::{fs, io::Write, path::PathBuf};
#[path = "order_segments/boundaries.rs"]
mod boundaries;
#[allow(dead_code)]
mod common;
#[path = "order_segments/corruption.rs"]
mod corruption;
#[allow(dead_code)]
#[path = "common/prepared.rs"]
mod fixtures;

fn segment(d: &common::Dir, index: usize) -> PathBuf {
    d.0.join(format!("seg-{:020}.pmj", index + 1))
}
fn fresh(tag: &str) -> (common::Dir, Writer) {
    let d = common::dir(tag);
    let w = Writer::open_segmented_live(&d.0, 7, LiveBound::Fresh)
        .unwrap()
        .0;
    (d, w)
}
fn reopen(d: &common::Dir) -> Writer {
    Writer::open_segmented_live(&d.0, 8, LiveBound::KnownOnDisk)
        .unwrap()
        .0
}
fn public(w: &mut Writer, id: u64) -> Result<pm_journal::Pending<PlaceOrder>, J> {
    let (p, r) = fixtures::prepared(id);
    w.append_prepared(0, 0, p, &r)
}
fn private(w: &mut Writer, id: u64, hash: [u8; 32]) -> Result<pm_journal::Pending<PlaceOrder>, J> {
    let i = fixtures::intent(id, OrderType::Fok, 0);
    let r = fixtures::reservation(i);
    let p = PrivatePrepared::from_intent(
        i,
        &r,
        fixtures::signed(OrderType::Fok, 0),
        hash,
        sha256(&fixtures::bytes(fixtures::SIG)),
    )
    .unwrap();
    w.append_private_prepared(0, 0, p, &r)
}
fn rows(w: &Writer) -> Vec<(u64, u16, Vec<u8>)> {
    let mut reader = FrameReader::new(w.journal_reader().unwrap());
    let mut rows = Vec::new();
    while let Some(record) = reader.next_record().unwrap() {
        assert_eq!(record.header.seq, u64::try_from(rows.len()).unwrap() + 1);
        rows.push((
            record.header.seq,
            record.header.kind,
            record.payload.to_vec(),
        ));
    }
    rows
}
fn snapshot(d: &common::Dir) -> Vec<(PathBuf, Vec<u8>)> {
    let mut stack = vec![d.0.clone()];
    let mut result = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() == "LOCK" {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                let bytes = if entry.file_type().unwrap().is_symlink() {
                    fs::read_link(entry.path())
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec()
                } else {
                    fs::read(entry.path()).unwrap()
                };
                result.push((entry.path().strip_prefix(&d.0).unwrap().into(), bytes));
            }
        }
    }
    result.sort();
    result
}
fn frame(seq: u64, kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode_record(
        &HeaderFields {
            seq,
            kind,
            schema_ver: 1,
            run_id: 7,
            utc_ns: 0,
            mono_ns: 0,
        },
        payload,
        &mut bytes,
    )
    .unwrap();
    bytes
}
fn tail(d: &common::Dir, index: usize, bytes: &[u8]) {
    let mut f = fs::File::options()
        .append(true)
        .open(segment(d, index))
        .unwrap();
    f.write_all(bytes).unwrap();
    f.sync_all().unwrap();
}

#[test]
fn rotation_preserves_issuer_but_never_expands_a_commit_proof() {
    let (d, mut w) = fresh("orders-authority");
    let mut places = w.outbox::<PlaceOrder>();
    let mut cancels = w.outbox::<CancelOrder>();
    places.queue(public(&mut w, 1).unwrap()).unwrap();
    let old = w.commit().unwrap().unwrap();
    w.rotate_segment().unwrap();
    assert!(w.commit().unwrap().is_none()); // SegmentStart is not application authority.
    places.queue(private(&mut w, 2, [2; 32]).unwrap()).unwrap();
    let cancel_bytes = br#"{"orderID":"fixture"}"#.to_vec();
    let cancel = Cancel::new(
        Target::OrderHash(sha256(&1u64.to_be_bytes())),
        Some(cancel_bytes.clone()),
    )
    .unwrap();
    cancels
        .queue(w.append_cancel(0, 0, cancel).unwrap())
        .unwrap();
    assert!(w.rotate_segment().is_err());
    assert!(w.journal_reader().is_err());
    let first = places.release(&old).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(
        first.into_iter().next().unwrap().into_request().3,
        fixtures::signed(OrderType::Fok, 0)
    );
    assert!(places.release(&old).unwrap().is_empty());
    assert!(cancels.release(&old).unwrap().is_empty());
    let (_other, mut foreign) = fresh("orders-wrong-issuer");
    foreign.append(6, 0, 0, b"foreign").unwrap();
    assert_eq!(
        places.release(&foreign.commit().unwrap().unwrap()).err(),
        Some(pm_journal::ReleaseError::WrongWriter)
    );
    assert_eq!(
        places.queue(public(&mut foreign, 3).unwrap()),
        Err(pm_journal::QueueError::WrongWriter)
    );
    let proof = w.commit().unwrap().unwrap();
    assert_eq!((proof.first_seq(), proof.last_seq()), (4, 5));
    assert_eq!(
        places
            .release(&proof)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .into_request()
            .3,
        fixtures::signed(OrderType::Fok, 0)
    );
    assert_eq!(
        cancels
            .release(&proof)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .into_request()
            .3,
        cancel_bytes
    );
    assert!(places.release(&proof).unwrap().is_empty());
    assert!(cancels.release(&proof).unwrap().is_empty());
    let before = rows(&w);
    let receipt = pm_journal::decode_prepared_receipt(&before[3].2).unwrap();
    assert_eq!(
        receipt.request_sha256(),
        &sha256(&fixtures::signed(OrderType::Fok, 0))
    );
    assert!(!String::from_utf8_lossy(&before[3].2).contains(fixtures::SIG));
    w.rotate_segment().unwrap();
    places.queue(public(&mut w, 4).unwrap()).unwrap(); // Lost, uncommitted process-local work.
    drop(w);
    let mut w = reopen(&d);
    assert_eq!(rows(&w)[..before.len()], before);
    assert_eq!(public(&mut w, 1).err(), Some(J::DuplicateIntent));
    assert_eq!(private(&mut w, 2, [9; 32]).err(), Some(J::DuplicateIntent));
    assert_eq!(private(&mut w, 5, [2; 32]).err(), Some(J::DuplicateHash));
    let pending = public(&mut w, 4).unwrap();
    let mut recovered = w.outbox::<PlaceOrder>();
    let proof = w.commit().unwrap().unwrap();
    assert!(recovered.release(&proof).unwrap().is_empty());
    recovered.queue(pending).unwrap();
    assert_eq!(recovered.release(&proof).unwrap().len(), 1);
    assert!(places.release(&proof).is_err());
    w.rotate_segment().unwrap(); // Reopened with a different run ID.
    drop(w);
    assert_eq!(reopen(&d).journal_segments(), 4);
}

#[test]
fn cut_in_second_segment_retains_backup_identity_and_hold_after_rotation() {
    let (d, mut w) = fresh("orders-cut-held");
    public(&mut w, 1).unwrap();
    w.commit().unwrap();
    w.rotate_segment().unwrap();
    let kept = fs::read(segment(&d, 1)).unwrap();
    public(&mut w, 2).unwrap();
    w.commit().unwrap();
    drop(w);
    let first = fs::read(segment(&d, 0)).unwrap();
    let manifest = fs::read(d.0.join("order-chain.manifest")).unwrap();
    let mut damaged = fs::read(segment(&d, 1)).unwrap();
    let len = damaged.len() - kept.len() - pm_codec::HEADER_LEN;
    damaged[kept.len() + 4..kept.len() + 8]
        .copy_from_slice(&(u32::try_from(len).unwrap() + 50).to_le_bytes());
    fs::write(segment(&d, 1), &damaged).unwrap();
    let (mut w, report) = Writer::open_segmented_live(&d.0, 8, LiveBound::KnownOnDisk).unwrap();
    let cut = report.cut.unwrap();
    assert_eq!(
        (cut.segment, cut.at, cut.len),
        (
            1,
            u64::try_from(kept.len()).unwrap(),
            u64::try_from(damaged.len() - kept.len()).unwrap()
        )
    );
    assert_eq!(fs::read(&cut.backup).unwrap(), damaged);
    assert_eq!(cut.backup_sha256, sha256(&damaged));
    assert_eq!(fs::read(segment(&d, 0)).unwrap(), first);
    assert_eq!(fs::read(segment(&d, 1)).unwrap(), kept);
    assert_eq!(
        fs::read(d.0.join("order-chain.manifest")).unwrap(),
        manifest
    );
    assert!(report.placement_hold.is_some());
    assert_eq!(public(&mut w, 2).err(), Some(J::DuplicateIntent));
    assert_eq!(
        private(&mut w, 3, sha256(&2u64.to_be_bytes())).err(),
        Some(J::DuplicateHash)
    );
    w.rotate_segment().unwrap();
    w.append(6, 0, 0, b"reconciliation remains usable").unwrap();
    let proof = w.commit().unwrap().unwrap();
    assert!(w.outbox::<PlaceOrder>().release(&proof).unwrap().is_empty());
    drop(w);
    let mut w = reopen(&d);
    assert_eq!(
        pm_journal::query_placement_hold(&d.0).unwrap().unwrap().cut,
        cut
    );
    assert_eq!(public(&mut w, 2).err(), Some(J::DuplicateIntent));
    drop(w);
    // A later cut has a smaller offset, but must be the reported latest hold.
    tail(&d, 2, b"PMJ1");
    let (w, report) = Writer::open_segmented_live(&d.0, 9, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(report.placement_hold.unwrap().cut.segment, 2);
    drop(w);
    let mut w = reopen(&d);
    assert_eq!(public(&mut w, 2).err(), Some(J::DuplicateIntent));
    assert_eq!(fs::read(&cut.backup).unwrap(), damaged);
}
