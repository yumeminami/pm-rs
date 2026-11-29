//! Differential oracle: the whole-buffer KnownOnDisk scan from 623d292.
//! Exercise its framing-before-payload rejection precedence against real files.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use super::*;

fn reference(bytes: &[u8]) -> Result<(u64, u64, Option<CutKind>), OpenError> {
    check_genesis(decode_at(bytes, 0).map_err(|_| OpenError::NonGenesisSegment)?)?;
    let mut tail = bytes;
    let mut seq = 0u64;
    let mut at = 0u64;
    let mut decision = None;
    while !tail.is_empty() {
        let reason = match decode_at(tail, 0) {
            Ok(frame) if seq.checked_add(1) == Some(frame.header.seq) => {
                seq = frame.header.seq;
                tail = tail.get(frame.total_len()..).unwrap();
                at = u64::try_from(bytes.len().saturating_sub(tail.len())).unwrap();
                continue;
            }
            Ok(_) => CorruptReason::SeqGap,
            Err(error) => match decide_tail(tail, error) {
                Ok(kind) => {
                    decision = Some(kind);
                    break;
                }
                Err(reason) => reason,
            },
        };
        return Err(OpenError::Refused {
            segment: 0,
            offset: at,
            reason,
        });
    }
    crate::records::durable_prepared_index(bytes.get(..usize::try_from(at).unwrap()).unwrap())
        .map_err(OpenError::Io)?;
    Ok((seq, at, decision))
}
fn frame(seq: u64, kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode_record(&header(7, seq, kind, 0, 0), payload, &mut bytes).unwrap();
    bytes
}
fn genesis() -> Vec<u8> {
    frame(1, SEGMENT_START, genesis_payload(7).as_bytes())
}
fn compare(bytes: &[u8], tag: &str) {
    let dir = crate::common::dir(tag);
    let path = dir.0.join(GENESIS);
    fs::write(&path, bytes).unwrap();
    let actual = Writer::open_live(&dir.0, 7, LiveBound::KnownOnDisk);
    match reference(bytes) {
        Err(expected) => {
            assert_eq!(actual.err(), Some(expected));
            assert_eq!(fs::read(path).unwrap(), bytes);
            assert!(!dir.0.join("backup").exists());
        }
        Ok((seq, at, cut)) => {
            let (writer, report) = actual.unwrap();
            assert_eq!(report.last_seq, Some(seq));
            assert_eq!(writer.synced_point().unwrap().offset, at);
            assert_eq!(report.cut.as_ref().map(|c| c.kind), cut);
            assert_eq!(
                fs::read(path).unwrap(),
                bytes.get(..usize::try_from(at).unwrap()).unwrap()
            );
            if let Some(cut) = report.cut {
                assert_eq!(cut.at, at);
                assert_eq!(
                    cut.len,
                    u64::try_from(bytes.len()).unwrap().saturating_sub(at)
                );
                assert_eq!(cut.backup_sha256, pm_codec::sha256(bytes));
                assert_eq!(fs::read(&cut.backup).unwrap(), bytes);
                assert_eq!(report.placement_hold.unwrap().cut, cut);
            } else {
                assert_eq!(report.placement_hold, None);
            }
        }
    }
}
#[test]
fn streaming_matches_reference_at_every_final_frame_cut_and_mutation() {
    let start = genesis();
    let complete = frame(2, 1, b"a payload for the final frame");
    for end in 0..=complete.len() {
        let mut bytes = start.clone();
        bytes.extend(complete.get(..end).unwrap());
        compare(&bytes, "stream-every-cut");
    }
    for at in 0..complete.len() {
        let mut mutated = complete.clone();
        *mutated.get_mut(at).unwrap() ^= 1;
        let mut bytes = start.clone();
        bytes.extend(mutated);
        compare(&bytes, "stream-every-byte");
    }
}
#[test]
fn streaming_preserves_payload_error_precedence_and_hidden_frame_refusal() {
    for kind in [3, 8] {
        let mut prefix = genesis();
        prefix.extend(frame(2, kind, b"invalid request"));
        for suffix in [
            vec![],
            b"PMJ1".to_vec(),
            vec![0; 64],
            frame(4, 1, b"gap"),
            vec![1; 44],
        ] {
            let mut bytes = prefix.clone();
            bytes.extend(suffix);
            compare(&bytes, "stream-error-precedence");
        }
    }
    let mut false_length = frame(2, 1, b"short");
    *false_length
        .get_mut(4..)
        .unwrap()
        .first_chunk_mut::<4>()
        .unwrap() = pm_codec::MAX_PAYLOAD.to_le_bytes();
    for prefix in [vec![0; 44], false_length] {
        let mut bytes = genesis();
        bytes.extend(prefix);
        bytes.extend(frame(3, 1, b"surviving later frame"));
        compare(&bytes, "stream-hidden-frame");
    }
}
#[test]
fn streaming_preserves_private_prepared_uniqueness() {
    let receipt = |id| {
        format!("private=1\trequest_sha256={}\trequest_len=900\texpiration=0\torder_type=Fok\tintent_id={id}\torder_hash={}\tsig_sha256={}", "01".repeat(32), "02".repeat(32), "03".repeat(32))
    };
    for id in [1, 2] {
        let mut bytes = genesis();
        bytes.extend(frame(2, 3, receipt(1).as_bytes()));
        compare(&bytes, "stream-private-clean");
        bytes.extend(frame(3, 3, receipt(id).as_bytes()));
        compare(&bytes, "stream-private-duplicate");
        bytes.extend(frame(5, 1, b"sequence takes precedence"));
        compare(&bytes, "stream-private-gap");
    }
}
