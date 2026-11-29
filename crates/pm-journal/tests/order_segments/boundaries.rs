//! Actual 64 MiB files exercise reservation before an entire 4 MiB round.
use super::*;
const MIB: u64 = 1 << 20;
fn fill(w: &mut Writer, target: u64) {
    while w.journal_bytes().unwrap() < target {
        let left = target - w.journal_bytes().unwrap();
        let frame_len = left.min(MIB);
        assert!(frame_len >= u64::try_from(pm_codec::HEADER_LEN).unwrap());
        let payload = vec![0xab; usize::try_from(frame_len).unwrap() - pm_codec::HEADER_LEN];
        w.append(13, 0, 0, &payload).unwrap();
        w.commit().unwrap().unwrap();
    }
}
#[test]
fn real_capacity_keeps_whole_round_and_validates_before_rotation() {
    let (d, mut w) = fresh("orders-real-capacity");
    public(&mut w, 1).unwrap();
    w.commit().unwrap().unwrap();
    fill(&mut w, 60 * MIB);
    let before = w.journal_bytes().unwrap();
    let payload = vec![1; usize::try_from(MIB).unwrap() - pm_codec::HEADER_LEN];
    let seq = w.append(13, 0, 0, &payload).unwrap();
    for _ in 0..3 {
        w.append(13, 0, 0, &payload).unwrap();
    }
    assert_eq!(w.append(13, 0, 0, b"x"), Err(J::RoundFull));
    assert!(w.rotate_segment().is_err());
    assert_eq!(w.journal_segments(), 1);
    assert_eq!(fs::metadata(segment(&d, 0)).unwrap().len(), before);
    let commit = w.commit().unwrap().unwrap();
    assert_eq!((commit.first_seq(), commit.last_seq()), (seq, seq + 3));
    assert_eq!(fs::metadata(segment(&d, 0)).unwrap().len(), 64 * MIB);
    assert_eq!(w.append(3, 0, 0, b"bypass"), Err(J::WrongKind));
    assert_eq!(
        w.append(13, 0, 0, &vec![0; usize::try_from(MIB).unwrap() + 1]),
        Err(J::PayloadTooBig)
    );
    assert_eq!(w.journal_segments(), 1);
    assert!(!d.0.join("order-chain.manifest").exists());
    assert_eq!(public(&mut w, 1).err(), Some(J::DuplicateIntent));
    assert_eq!(w.journal_segments(), 1);
    let mut outbox = w.outbox::<PlaceOrder>();
    let pending = public(&mut w, 2).unwrap();
    assert_eq!(pending.seq(), commit.last_seq() + 2);
    assert_eq!(w.journal_segments(), 2);
    outbox.queue(pending).unwrap();
    assert!(outbox.release(&commit).unwrap().is_empty());
    let proof = w.commit().unwrap().unwrap();
    assert_eq!(outbox.release(&proof).unwrap().len(), 1);
    let first_hash = sha256(&fs::read(segment(&d, 0)).unwrap());
    drop(w);
    let mut w = reopen(&d);
    assert_eq!(w.journal_segments(), 2);
    assert_eq!(public(&mut w, 1).err(), Some(J::DuplicateIntent));
    assert_eq!(public(&mut w, 2).err(), Some(J::DuplicateIntent));
    assert_eq!(sha256(&fs::read(segment(&d, 0)).unwrap()), first_hash);
}

#[test]
fn oversized_legacy_first_file_is_preserved_and_rotated_on_next_round() {
    let (d, mut w) = common::fresh("orders-legacy-oversize");
    fill(&mut w, 65 * MIB);
    drop(w);
    let original = sha256(&fs::read(segment(&d, 0)).unwrap());
    let w = reopen(&d);
    assert_eq!(w.journal_segments(), 1);
    assert!(!d.0.join("order-chain.manifest").exists());
    drop(w); // Read-only open did not migrate.
    let mut w = reopen(&d);
    public(&mut w, 1).unwrap();
    w.commit().unwrap().unwrap();
    assert_eq!(w.journal_segments(), 2);
    assert_eq!(fs::metadata(segment(&d, 0)).unwrap().len(), 65 * MIB);
    drop(w);
    assert_eq!(reopen(&d).journal_segments(), 2);
    assert_eq!(sha256(&fs::read(segment(&d, 0)).unwrap()), original);
}
