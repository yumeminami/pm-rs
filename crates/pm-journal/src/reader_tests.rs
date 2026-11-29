//! Streaming must agree with the slice decoder without reading past corruption.
#![allow(clippy::unwrap_used, clippy::disallowed_macros)]
use super::*;
use std::io::Cursor;

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    pm_codec::encode_record(
        &crate::writer::header(7, 19, 1, 20, 21),
        payload,
        &mut bytes,
    )
    .unwrap();
    bytes
}
struct Fragmented<R> {
    source: R,
    width: usize,
    interrupt: bool,
}
impl<R: Read> Read for Fragmented<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(ErrorKind::Interrupted.into());
        }
        let count = bytes.len().min(self.width);
        self.source.read(bytes.get_mut(..count).unwrap())
    }
}
#[test]
fn short_interrupted_reads_match_slice_decoder() {
    for size in [0, 1, 72, 4096] {
        let bytes = frame(&vec![b'P'; size]);
        let expected = decode_at(&bytes, 0).unwrap();
        for width in [1, 7, 43, 44, 4096] {
            let mut reader = FrameReader::new(Fragmented {
                source: bytes.as_slice(),
                width,
                interrupt: false,
            });
            assert_eq!(reader.next_record().unwrap(), Some(expected));
            assert_eq!(reader.offset(), u64::try_from(bytes.len()).unwrap());
            assert_eq!(reader.next_record().unwrap(), None);
            assert_eq!(reader.next_record().unwrap(), None);
        }
    }
}
#[test]
fn every_incomplete_boundary_refuses_and_poison_is_terminal() {
    let bytes = frame(b"a payload that ends after the header");
    for end in 1..bytes.len() {
        let partial = bytes.get(..end).unwrap();
        let mut reader = FrameReader::new(partial);
        assert_eq!(
            reader.next_record(),
            Err(decode_at(partial, 0).unwrap_err().into())
        );
        assert_eq!(reader.offset(), 0);
        assert_eq!(reader.next_record(), Err(FrameReadError::Failed));
    }
}
#[test]
fn malicious_length_or_magic_never_allocates_or_reads_payload() {
    for bad_magic in [false, true] {
        let mut bytes = frame(b"payload must not be read");
        if bad_magic {
            *bytes.first_mut().unwrap() = b'Q';
        } else {
            *bytes.get_mut(4..).unwrap().first_chunk_mut::<4>().unwrap() = u32::MAX.to_le_bytes();
        }
        let expected = decode_at(&bytes, 0).unwrap_err();
        let mut reader = FrameReader::new(Cursor::new(bytes));
        assert_eq!(reader.next_record(), Err(expected.into()));
        assert_eq!(reader.bytes.capacity(), HEADER_LEN);
        assert_eq!(reader.input.position(), u64::try_from(HEADER_LEN).unwrap());
        assert_eq!(reader.next_record(), Err(FrameReadError::Failed));
        assert_eq!(reader.input.position(), u64::try_from(HEADER_LEN).unwrap());
    }
}
#[test]
fn bad_crc_does_not_skip_to_a_later_valid_record() {
    let first = frame(b"valid");
    let mut bad = frame(b"damaged");
    *bad.last_mut().unwrap() ^= 1;
    let mut bytes = first.clone();
    bytes.extend(&bad);
    bytes.extend(&first);
    let mut reader = FrameReader::new(Cursor::new(bytes));
    assert!(reader.next_record().unwrap().is_some());
    assert_eq!(reader.next_record(), Err(DecodeError::BadCrc.into()));
    assert_eq!(reader.offset(), u64::try_from(first.len()).unwrap());
    let position = reader.input.position();
    assert_eq!(reader.next_record(), Err(FrameReadError::Failed));
    assert_eq!(reader.input.position(), position);
}
struct Fault {
    source: Cursor<Vec<u8>>,
    at: u64,
}
impl Read for Fault {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let left = self.at.saturating_sub(self.source.position());
        if left == 0 {
            return Err(ErrorKind::Other.into());
        }
        let n = bytes.len().min(usize::try_from(left).unwrap());
        self.source.read(bytes.get_mut(..n).unwrap())
    }
}
#[test]
fn io_errors_are_not_eof_or_repairable_torn_frames() {
    for at in [0, 1, 43, 44, 48] {
        let mut reader = FrameReader::new(Fault {
            source: Cursor::new(frame(b"payload")),
            at,
        });
        assert_eq!(
            reader.next_record(),
            Err(FrameReadError::Io(ErrorKind::Other))
        );
        assert_eq!(reader.offset(), 0);
        assert_eq!(reader.next_record(), Err(FrameReadError::Failed));
    }
}
#[test]
fn maximum_payload_and_repeated_frames_bound_the_reused_allocation() {
    let bytes = frame(&vec![1; usize::try_from(pm_codec::MAX_PAYLOAD).unwrap()]);
    let mut reader = FrameReader::new(Cursor::new(&bytes));
    assert_eq!(
        reader.next_record().unwrap(),
        Some(decode_at(&bytes, 0).unwrap())
    );
    assert_eq!(reader.bytes.capacity(), bytes.len());
    // Reuse the input without retaining a long synthetic log. The reader's
    // verified offset still grows, but its owned allocation must not.
    let small = frame(&[2; 1024]);
    let bound = reader.bytes.capacity();
    reader.input = Cursor::new(&small);
    for _ in 0..1024 {
        reader.input.set_position(0);
        assert!(reader.next_record().unwrap().is_some());
        assert_eq!(reader.bytes.capacity(), bound);
    }
    assert_eq!(
        reader.offset(),
        u64::try_from(bytes.len().saturating_add(small.len().saturating_mul(1024))).unwrap()
    );
}
