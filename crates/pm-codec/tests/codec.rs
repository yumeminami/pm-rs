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

fn golden() -> Vec<u8> {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/pmj/header_golden.hex"),
    )
    .unwrap()
    .split_whitespace()
    .map(|hex| u8::from_str_radix(hex, 16).unwrap())
    .collect()
}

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
    let input = b"123456789";
    let whole = crc32c(0, input);
    assert_eq!(whole, 0xe3069283);
    for cut in 0..=input.len() {
        assert_eq!(crc32c(crc32c(0, &input[..cut]), &input[cut..]), whole);
    }
}

#[test]
fn crc32c_table_vs_bitwise() {
    let mut seed = 0x123456789abcdef_u64;
    for len in (0..=300).chain([4096, 65537, 1 << 20]) {
        let init = u32::from_le_bytes(seed.to_le_bytes()[..4].try_into().unwrap());
        let bytes: Vec<_> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed.to_le_bytes()[0]
            })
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
    assert_eq!(frame, golden());
    assert_eq!(&frame[..4], b"PMJ1");
    assert_eq!(frame[4..8], 3u32.to_le_bytes());
    let crc = 0xaa2f023cu32;
    assert_eq!(frame[8..12], crc.to_le_bytes());
    assert_eq!(frame[12..20], FIELDS.seq.to_le_bytes());
    assert_eq!(frame[20..22], FIELDS.kind.to_le_bytes());
    assert_eq!(frame[22..24], FIELDS.schema_ver.to_le_bytes());
    assert_eq!(frame[24..28], FIELDS.run_id.to_le_bytes());
    assert_eq!(frame[28..36], FIELDS.utc_ns.to_le_bytes());
    assert_eq!(frame[36..44], FIELDS.mono_ns.to_le_bytes());
    assert_eq!(&frame[44..], b"k=v");
    out.push(0xff);
    let view = decode_at(&out, 1).unwrap();
    assert_eq!(
        view.header,
        Header {
            len: 3,
            crc,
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
    let mut frame = golden();
    frame.truncate(HEADER_LEN);
    for (slot, byte) in frame[4..8].iter_mut().zip((MAX_PAYLOAD + 1).to_le_bytes()) {
        *slot = byte;
    }
    assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::LenTooBig);
    let mut out = vec![42];
    let payload = vec![
        0;
        usize::try_from(MAX_PAYLOAD)
            .unwrap()
            .checked_add(1)
            .unwrap()
    ];
    assert_eq!(
        encode_record(&FIELDS, &payload, &mut out),
        Err(EncodeError::PayloadTooBig)
    );
    assert_eq!(out, [42]);
    encode_record(&FIELDS, &payload[1..], &mut out).unwrap();
    assert_eq!(decode_at(&out, 1).unwrap().header.len, MAX_PAYLOAD);
}

#[test]
fn flip_each_len_byte_bad_crc() {
    for bit in 0..32 {
        let mut frame = golden();
        frame[4usize.checked_add(bit / 8).unwrap()] ^= 1 << (bit % 8);
        let len = u32::from_le_bytes(frame[4..8].try_into().unwrap());
        if len > MAX_PAYLOAD {
            assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::LenTooBig);
            let stored = u32::from_le_bytes(frame[8..12].try_into().unwrap());
            frame[8..12].fill(0);
            assert_ne!(crc32c(0, &frame[4..]), stored);
        } else {
            frame.resize(
                HEADER_LEN
                    .checked_add(usize::try_from(len).unwrap())
                    .unwrap(),
                0,
            );
            assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::BadCrc);
        }
    }
    let mut frame = golden();
    frame[8] ^= 1;
    assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::BadCrc);
}

#[test]
fn decode_short_at_every_truncation() {
    let mut frame = golden();
    for cut in 0..frame.len() {
        assert_eq!(decode_at(&frame[..cut], 0).unwrap_err(), DecodeError::Short);
    }
    assert_eq!(
        decode_at(&frame, usize::MAX).unwrap_err(),
        DecodeError::Short
    );
    frame[0] ^= 1;
    assert_eq!(decode_at(&frame, 0).unwrap_err(), DecodeError::BadMagic);
}

#[test]
fn golden_rejects_each_damaged_byte_after_magic() {
    let original = golden();
    for offset in 4..original.len() {
        let mut frame = original.clone();
        frame[offset] ^= 1;
        let len = u32::from_le_bytes(frame[4..8].try_into().unwrap());
        if len <= MAX_PAYLOAD {
            frame.resize(
                HEADER_LEN
                    .checked_add(usize::try_from(len).unwrap())
                    .unwrap(),
                0,
            );
        }
        assert!(
            matches!(
                decode_at(&frame, 0),
                Err(DecodeError::BadCrc | DecodeError::LenTooBig)
            ),
            "offset={offset}"
        );
    }
}
