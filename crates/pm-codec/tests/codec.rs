//! Exercise the public framing API against independent PMJ1 bytes and a
//! bitwise CRC oracle. Corrupt and incomplete frames must report the specified
//! error. Round trips alone would allow matching reader and writer mistakes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests assert wire-format guarantees."
)]

use pm_codec::{
    crc32c, decode_at, encode_record, DecodeError, EncodeError, Header, HeaderFields, HEADER_LEN,
    MAX_PAYLOAD,
};

const FIELDS: HeaderFields = HeaderFields {
    seq: 0x0807060504030201,
    kind: 0x0a09,
    schema_ver: 0x0c0b,
    run_id: 0x100f0e0d,
    utc_ns: 0x1817161514131211,
    mono_ns: 0x201f1e1d1c1b1a19,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/pmj")
        .join(name);
    std::fs::read_to_string(path)
        .unwrap()
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect()
}

const GOLDEN: &str = "header_golden.hex";
const EMPTY: &str = "header_empty.hex";

fn bitwise(init: u32, bytes: &[u8]) -> u32 {
    let mut crc = !init;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let low_bit = crc & 1;
            crc >>= 1;
            if low_bit != 0 {
                crc ^= 0x82f63b78;
            }
        }
    }
    !crc
}

#[test]
fn crc32c_known_vector() {
    assert_eq!(crc32c(0, &[]), 0);
    assert_eq!(crc32c(0, &[0; 32]), 0x8a9136aa);
    assert_eq!(crc32c(0, &[0xff; 32]), 0x62a8ab43);
    assert_eq!(crc32c(0, &(0..32).collect::<Vec<_>>()), 0x46dd794e);
    assert_eq!(crc32c(0, &(0..32).rev().collect::<Vec<_>>()), 0x113fdb5c);
    assert_eq!(crc32c(0, &fixture("iscsi_read_pdu.hex")), 0xd9963a56);
    let input = b"123456789";
    let whole = crc32c(0, input);
    assert_eq!(whole, 0xe3069283);
    for cut in 0..=input.len() {
        assert_eq!(crc32c(crc32c(0, &input[..cut]), &input[cut..]), whole);
    }
}

fn random(seed: &mut u64) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    u32::from_le_bytes(seed.to_le_bytes()[..4].try_into().unwrap())
}

#[test]
fn crc32c_table_vs_bitwise() {
    let mut seed = 0x123456789abcdef_u64;
    for len in (0..=300).chain([4096, 65537, 1 << 20]) {
        let init = u32::from_le_bytes(seed.to_le_bytes()[..4].try_into().unwrap());
        let bytes: Vec<_> = (0..len)
            .map(|_| random(&mut seed).to_le_bytes()[0])
            .collect();
        assert_eq!(crc32c(init, &bytes), bitwise(init, &bytes), "len={len}");
    }
}

#[test]
fn header_round_trip_and_offset_golden() {
    let mut out = vec![0xff];
    encode_record(&FIELDS, b"k=v", &mut out).unwrap();
    assert_eq!(out[0], 0xff);
    let frame = &out[1..];
    assert_eq!(frame, fixture(GOLDEN));
    out.push(0xff);
    let view = decode_at(&out, 1).unwrap();
    assert_eq!(
        view.header,
        Header {
            len: 3,
            crc: 0xaa2f023c,
            seq: FIELDS.seq,
            kind: FIELDS.kind,
            schema_ver: FIELDS.schema_ver,
            run_id: FIELDS.run_id,
            utc_ns: FIELDS.utc_ns,
            mono_ns: FIELDS.mono_ns,
        }
    );
    assert_eq!(view.payload, b"k=v");
    assert_eq!(view.total_len(), 47);
}

#[test]
fn len_over_1_mib_rejected() {
    assert_eq!(MAX_PAYLOAD, 1_048_576);
    assert_eq!(HEADER_LEN, 44);
    let mut frame = fixture(GOLDEN);
    *frame[4..].first_chunk_mut().unwrap() = 1_048_577u32.to_le_bytes();
    assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::LenTooBig);
    frame[3] ^= 1;
    assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::BadMagic);
    let mut out = vec![42];
    let payload = vec![42; 1_048_576 + 1];
    assert_eq!(
        encode_record(&FIELDS, &payload, &mut out),
        Err(EncodeError::PayloadTooBig)
    );
    assert_eq!(out, [42]);
    for len in [1_048_575, 1_048_576] {
        out.truncate(1);
        encode_record(&FIELDS, &payload[..len], &mut out).unwrap();
        let view = decode_at(&out, 1).unwrap();
        assert_eq!(usize::try_from(view.header.len).unwrap(), len);
        assert_eq!(view.payload, &payload[..len]);
    }
}

#[test]
fn empty_golden_and_corruption() {
    let mut out = Vec::new();
    encode_record(&FIELDS, &[], &mut out).unwrap();
    assert_eq!(out, fixture(EMPTY));
    let view = decode_at(&out, 0).unwrap();
    assert!(view.payload.is_empty());
    assert_eq!(view.total_len(), 44);
    for byte in (8..12).chain([12, 20, 24]) {
        for bit in 0..8 {
            let mut frame = out.clone();
            frame[byte] ^= 1 << bit;
            assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::BadCrc);
        }
    }
}

#[test]
fn golden_corruption_and_truncation() {
    use DecodeError::*;
    let original = fixture(GOLDEN);
    assert_eq!(decode_at(&original, usize::MAX).unwrap_err(), Short);
    for byte in 0..original.len() {
        assert_eq!(decode_at(&original[..byte], 0).unwrap_err(), Short);
        if (4..8).contains(&byte) {
            continue; // flip_each_len_byte_bad_crc exercises length mutations.
        }
        for bit in 0..if byte < 4 { 8 } else { 1 } {
            let mut frame = original.clone();
            frame[byte] ^= 1 << bit;
            let error = if byte < 4 { BadMagic } else { BadCrc };
            assert_eq!(decode_at(&frame, 0), Err(error));
        }
    }
}

/// Checks error order: an in-range change gives BadCrc, an oversized length gives LenTooBig.
/// Changing the payload extent also changes the checksum input, so this cannot prove CRC coverage of len.
#[test]
fn flip_each_len_byte_bad_crc() {
    let original = fixture(GOLDEN);
    for byte in 4..8 {
        for bit in 0..8 {
            let mut frame = original.clone();
            frame[byte] ^= 1 << bit;
            let len = u32::from_le_bytes(frame[4..8].try_into().unwrap());
            if len <= MAX_PAYLOAD {
                frame.resize(HEADER_LEN + usize::try_from(len).unwrap(), 0);
                assert_eq!(decode_at(&frame, 0), Err(DecodeError::BadCrc));
            } else {
                assert_eq!(decode_at(&frame, 0), Err(DecodeError::LenTooBig));
                let stored = frame[8..12].to_vec();
                frame[8..12].fill(0);
                assert_ne!(crc32c(0, &frame[4..]).to_le_bytes()[..], stored);
            }
        }
    }
}

#[test]
fn declared_length_without_payload() {
    use pm_codec::header_len_at;
    let mut frame = Vec::new();
    encode_record(&FIELDS, b"x=1", &mut frame).unwrap();
    assert_eq!(header_len_at(&frame[..HEADER_LEN], 0), Some(3));
    assert_eq!(header_len_at(&frame[..HEADER_LEN - 1], 0), None);
    let mut buf = frame.clone();
    for len in [MAX_PAYLOAD + 1, 5] {
        buf.extend_from_slice(&frame[..4]);
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&frame[8..]);
    }
    assert_eq!(header_len_at(&buf, 0), Some(3));
    assert_eq!(header_len_at(&buf, frame.len()), None);
    assert_eq!(header_len_at(&buf, 2 * frame.len()), Some(5));
    assert_eq!(header_len_at(&buf, buf.len() + 1), None);
}

#[test]
fn frame_differential_vs_reference() {
    use DecodeError::*;
    fn reference(buf: &[u8], off: usize) -> Result<(u32, u64, &[u8]), DecodeError> {
        let frame = buf.get(off..).ok_or(Short)?;
        let header = frame.get(..44).ok_or(Short)?;
        if &header[..4] != b"PMJ1" {
            return Err(BadMagic);
        }
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if len > 1_048_576 {
            return Err(LenTooBig);
        }
        let payload = frame[44..]
            .get(..usize::try_from(len).unwrap())
            .ok_or(Short)?;
        let domain = [&header[4..8], &[0; 4], &header[12..], payload].concat();
        if bitwise(0, &domain).to_le_bytes() != header[8..12] {
            return Err(BadCrc);
        }
        let seq = u64::from_le_bytes(header[12..20].try_into().unwrap());
        Ok((len, seq, payload))
    }
    let template = fixture(EMPTY);
    let mut seed = 42;
    let mut next = || usize::try_from(random(&mut seed)).unwrap();
    let mut seen = [false; 5];
    for _ in 0..20_000 {
        let payload: Vec<_> = (0..next() % 401).map(|_| next().to_le_bytes()[0]).collect();
        let mut frame = Vec::new();
        encode_record(&FIELDS, &payload, &mut frame).unwrap();
        let mut expected = template.clone();
        expected.extend_from_slice(&payload);
        *expected[4..].first_chunk_mut().unwrap() =
            u32::try_from(payload.len()).unwrap().to_le_bytes();
        expected[8..12].fill(0);
        let crc = bitwise(0, &expected[4..]);
        *expected[8..].first_chunk_mut().unwrap() = crc.to_le_bytes();
        assert_eq!(frame, expected);
        let index = next().checked_rem(frame.len()).unwrap();
        match next() % 7 {
            0 => frame[index] ^= 1 << (next() % 8),
            1 => frame.truncate(index),
            2 => {
                let arbitrary = u32::try_from(next()).unwrap();
                let lens = [0, 1_048_576, 1_048_577, u32::MAX, arbitrary];
                *frame[4..].first_chunk_mut().unwrap() = lens[next() % 5].to_le_bytes();
            }
            3 => frame[index..].fill(0),
            4 => frame[3] = b'0',
            5 => frame[3] = b'2',
            _ => {}
        }
        for off in [0, index, usize::MAX - (next() % 64)] {
            let result = decode_at(&frame, off)
                .map(|v| (v.header.len, v.header.seq, v.payload.as_ptr_range()));
            let oracle = reference(&frame, off);
            assert_eq!(
                result,
                oracle.map(|(len, seq, p)| (len, seq, p.as_ptr_range()))
            );
            seen[match oracle {
                Ok(_) => 0,
                Err(Short) => 1,
                Err(BadMagic) => 2,
                Err(LenTooBig) => 3,
                Err(BadCrc) => 4,
            }] = true;
        }
    }
    assert_eq!(seen, [true; 5]);
}

#[test]
fn crc_covers_len_field() {
    let mut frame = Vec::new();
    encode_record(&FIELDS, b"k=v", &mut frame).unwrap();
    let stored = u32::from_le_bytes(frame[8..12].try_into().unwrap());
    let rest = &frame[12..];
    let with_len = crc32c(0, &[&frame[4..8], &[0; 4], rest].concat());
    let no_len = crc32c(0, &[&[0; 4][..], rest].concat());
    assert_eq!(stored, with_len);
    assert_ne!(stored, no_len);
    assert!(decode_at(&frame, 0).is_ok());

    let mut damaged = frame.clone();
    for (byte, replacement) in damaged[8..12].iter_mut().zip(no_len.to_le_bytes()) {
        *byte = replacement;
    }
    assert_eq!(decode_at(&damaged, 0), Err(DecodeError::BadCrc));
}
