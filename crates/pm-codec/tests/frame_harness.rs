//! Exhaustive and property checks for PMJ1 `encode_record` and `decode_at`.
//!
//! The tests compare the public API with a standalone reference encoder and
//! decoder written from LOG_FORMAT.md section 2. They cover every prefix of a
//! valid frame, every single-bit flip, explicit lengths (0, the 1 MiB cap,
//! cap+1, `u32::MAX` and neighbours), hostile offsets near `usize::MAX`,
//! boundary payload sizes, a bad-magic-plus-over-cap ordering case, and a
//! multi-record walk.
//!
//! Overlap: `tests/codec.rs` already ships `frame_differential_vs_reference`
//! (a trimmed 20_000-iteration random mutation loop) and the RFC 3720 B.4 CRC
//! vectors. This file does not repeat those tests. The larger random
//! differential lives in `random_differential_full`, which is `#[ignore]` so
//! the default `cargo test` stays under a few seconds. Enable it with
//! `cargo test -p pm-codec --test frame_harness -- --ignored`.
//!
//! The reference is independent of the code under test. It uses the literals
//! 44, 1_048_576 and `b"PMJ1"`, plus a local bitwise CRC32C (reflected
//! polynomial 0x82F63B78, init and xorout 0xFFFFFFFF). It never calls
//! `crc32c`, `encode_record` or `decode_at`. It shares `DecodeError` only as
//! the comparison type. Rejected alternatives: feeding the public `crc32c`
//! into the oracle (a matching bug would pass) and using the `rand` crate
//! (extra dependency, non-deterministic).
//!
//! All tests are deterministic: a fixed-seed xorshift PRNG, no `rand` crate
//! and no clock. On the review host the default suite finished in 2.0s and
//! the ignored loop in 4.8s. A mismatch fails with `assert_eq!` on the
//! observed frame or error.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests assert wire-format guarantees."
)]

use pm_codec::{decode_at, encode_record, DecodeError, EncodeError, HeaderFields};

fn bitwise_crc32c(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let low_bit = crc & 1;
            crc >>= 1;
            if low_bit != 0 {
                crc ^= 0x82F6_3B78;
            }
        }
    }
    !crc
}

fn fields(seq: u64) -> HeaderFields {
    HeaderFields {
        seq,
        kind: 7,
        schema_ver: 1,
        run_id: 9,
        utc_ns: 11,
        mono_ns: 13,
    }
}

fn ref_encode(header: &HeaderFields, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&header.seq.to_le_bytes());
    body.extend_from_slice(&header.kind.to_le_bytes());
    body.extend_from_slice(&header.schema_ver.to_le_bytes());
    body.extend_from_slice(&header.run_id.to_le_bytes());
    body.extend_from_slice(&header.utc_ns.to_le_bytes());
    body.extend_from_slice(&header.mono_ns.to_le_bytes());
    body.extend_from_slice(payload);
    let len = u32::try_from(payload.len()).unwrap();
    let mut domain = len.to_le_bytes().to_vec();
    domain.extend_from_slice(&[0; 4]);
    domain.extend_from_slice(&body);
    let mut out = b"PMJ1".to_vec();
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bitwise_crc32c(&domain).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn ref_decode(buf: &[u8], off: usize) -> Result<(u32, u64, &[u8]), DecodeError> {
    use DecodeError::{BadCrc, BadMagic, LenTooBig, Short};
    let frame = buf.get(off..).ok_or(Short)?;
    let header = frame.get(..44).ok_or(Short)?;
    if header.get(..4) != Some(&b"PMJ1"[..]) {
        return Err(BadMagic);
    }
    let len = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if len > 1_048_576 {
        return Err(LenTooBig);
    }
    let payload_len = usize::try_from(len).map_err(|_| Short)?;
    let end = 44usize.checked_add(payload_len).ok_or(Short)?;
    let payload = frame.get(44..end).ok_or(Short)?;
    let mut domain = Vec::new();
    domain.extend_from_slice(&header[4..8]);
    domain.extend_from_slice(&[0; 4]);
    domain.extend_from_slice(&header[12..]);
    domain.extend_from_slice(payload);
    if bitwise_crc32c(&domain) != u32::from_le_bytes(header[8..12].try_into().unwrap()) {
        return Err(BadCrc);
    }
    Ok((
        len,
        u64::from_le_bytes(header[12..20].try_into().unwrap()),
        payload,
    ))
}

fn observe(buf: &[u8], off: usize) -> Result<(u32, u64, &[u8]), DecodeError> {
    decode_at(buf, off).map(|view| (view.header.len, view.header.seq, view.payload))
}

fn assert_same(buf: &[u8], off: usize) {
    let actual = decode_at(buf, off);
    let expected = ref_decode(buf, off);
    assert_eq!(
        actual
            .as_ref()
            .map(|view| (view.header.len, view.header.seq, view.payload))
            .map_err(|error| *error),
        expected,
        "off={off}"
    );
    if let Ok(view) = actual {
        let start = off.checked_add(44).unwrap();
        let end = start.checked_add(view.payload.len()).unwrap();
        assert_eq!(view.payload, &buf[start..end]);
        assert_eq!(
            view.total_len(),
            44usize.checked_add(view.payload.len()).unwrap()
        );
    }
}

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, max: u64) -> u64 {
        if max == 0 {
            0
        } else {
            self.next().checked_rem(max).unwrap()
        }
    }

    fn byte(&mut self) -> u8 {
        u8::try_from(self.next() & 0xFF).unwrap()
    }
}

#[test]
fn encode_matches_reference_and_boundaries() {
    let mut rng = XorShift(42);
    for _ in 0..3_000 {
        let payload: Vec<u8> = (0..rng.below(400)).map(|_| rng.byte()).collect();
        let header = fields(rng.next());
        let mut out = vec![0xAB; usize::try_from(rng.below(5)).unwrap()];
        let prefix = out.clone();
        encode_record(&header, &payload, &mut out).unwrap();
        assert_eq!(&out[..prefix.len()], &prefix[..]);
        assert_eq!(&out[prefix.len()..], ref_encode(&header, &payload));
    }
    for len in [0usize, 1, 1_048_575, 1_048_576] {
        let payload = vec![0x5A; len];
        let mut out = Vec::new();
        encode_record(&fields(1), &payload, &mut out).unwrap();
        assert_eq!(out, ref_encode(&fields(1), &payload));
        assert_eq!(
            observe(&out, 0),
            Ok((u32::try_from(len).unwrap(), 1, payload.as_slice()))
        );
    }
    for len in [1_048_577usize, 2_097_152] {
        let mut out = vec![1, 2, 3];
        assert_eq!(
            encode_record(&fields(1), &vec![0; len], &mut out),
            Err(EncodeError::PayloadTooBig)
        );
        assert_eq!(out, [1, 2, 3]);
    }
}

#[test]
fn exhaustive_prefix_bitflip_len_and_offsets() {
    let frame = ref_encode(&fields(0x0102_0304_0506_0708), b"k=v\tx=1");
    for pad in [0usize, 1, 3] {
        for cut in 0..=frame.len() {
            let mut buf = vec![0_u8; pad];
            buf.extend_from_slice(&frame[..cut]);
            for off in 0..=buf.len().checked_add(2).unwrap() {
                assert_same(&buf, off);
            }
        }
    }
    for bit in 0..frame.len().checked_mul(8).unwrap() {
        for extra in [0usize, 64, 1_048_576] {
            let mut buf = frame.clone();
            buf[bit / 8] ^= 1 << (bit % 8);
            buf.resize(frame.len().checked_add(extra).unwrap(), 0);
            let result = observe(&buf, 0);
            assert_eq!(result, ref_decode(&buf, 0), "bit={bit} extra={extra}");
            assert!(result.is_err(), "bit flip accepted bit={bit}");
        }
    }
    let lens = [
        0_u32,
        1,
        6,
        7,
        8,
        1_048_575,
        1_048_576,
        1_048_577,
        0x7FFF_FFFF,
        0x8000_0000,
        u32::MAX,
    ];
    for len in lens {
        for extra in [0usize, 1_048_576, 1_048_577] {
            let mut buf = frame.clone();
            *buf[4..].first_chunk_mut().unwrap() = len.to_le_bytes();
            buf.resize(frame.len().checked_add(extra).unwrap(), 0);
            assert_eq!(observe(&buf, 0), ref_decode(&buf, 0), "len={len:#x}");
        }
    }
    let empty = ref_encode(&fields(5), b"");
    assert_eq!(observe(&empty, 0), Ok((0, 5, &b""[..])));
    let mut bad_crc = empty.clone();
    bad_crc[8] ^= 0x80;
    assert_eq!(observe(&bad_crc, 0), Err(DecodeError::BadCrc));
    for len in [0usize, 1, 43, 44, 45, 4096] {
        assert_same(&vec![0_u8; len], 0);
    }
    let mut version = frame.clone();
    version[3] = b'2';
    assert_eq!(observe(&version, 0), Err(DecodeError::BadMagic));
    let mut order = version;
    *order[4..].first_chunk_mut().unwrap() = 1_048_577_u32.to_le_bytes();
    assert_eq!(observe(&order, 0), Err(DecodeError::BadMagic));
    assert_eq!(ref_decode(&order, 0), Err(DecodeError::BadMagic));
    let hostile = [
        usize::MAX,
        usize::MAX - 1,
        usize::MAX - 43,
        usize::MAX - 44,
        usize::MAX / 2,
        frame.len(),
        frame.len().checked_add(1).unwrap(),
        frame.len().checked_sub(43).unwrap(),
        frame.len().checked_sub(44).unwrap(),
    ];
    for off in hostile {
        assert_same(&frame, off);
    }
}

#[test]
fn chain_walk() {
    let mut buf = Vec::new();
    for seq in 0..50_u64 {
        let payload = vec![u8::try_from(seq).unwrap(); usize::try_from((seq * 37) % 200).unwrap()];
        encode_record(&fields(seq), &payload, &mut buf).unwrap();
    }
    let mut off = 0usize;
    let mut seq = 0_u64;
    while off < buf.len() {
        let view = decode_at(&buf, off).unwrap();
        assert_eq!(view.header.seq, seq);
        off = off.checked_add(view.total_len()).unwrap();
        seq = seq.checked_add(1).unwrap();
    }
    assert_eq!((off, seq), (buf.len(), 50));
}

#[test]
#[ignore = "opt-in 600k-decode random loop; run with --ignored"]
fn random_differential_full() {
    let mut rng = XorShift(0xDEAD_BEEF_CAFE_F00D);
    let mut seen = [0_u64; 5];
    for iter in 0..200_000_u64 {
        let mut buf: Vec<u8> = (0..rng.below(8)).map(|_| rng.byte()).collect();
        let mut starts = Vec::new();
        let records = 1u64.checked_add(rng.below(3)).unwrap();
        for seq in 0..records {
            starts.push(buf.len());
            let payload: Vec<u8> = (0..rng.below(120)).map(|_| rng.byte()).collect();
            buf.extend_from_slice(&ref_encode(&fields(seq), &payload));
        }
        let index = usize::try_from(rng.below(u64::try_from(buf.len()).unwrap())).unwrap();
        match rng.below(8) {
            0 => {}
            1 | 2 => buf[index] ^= 1 << rng.below(8),
            3 => buf.truncate(
                usize::try_from(
                    rng.below(u64::try_from(buf.len()).unwrap().checked_add(1).unwrap()),
                )
                .unwrap(),
            ),
            4 => {
                let start = starts
                    [usize::try_from(rng.below(u64::try_from(starts.len()).unwrap())).unwrap()];
                let lens = [
                    0_u32,
                    1_048_576,
                    1_048_577,
                    u32::MAX,
                    rng.next().try_into().unwrap_or(0),
                ];
                let field = start.checked_add(4).unwrap();
                *buf[field..].first_chunk_mut().unwrap() =
                    lens[usize::try_from(rng.below(5)).unwrap()].to_le_bytes();
            }
            5 => {
                for byte in &mut buf[index..] {
                    *byte = 0;
                }
            }
            6 => {
                buf[index] = rng.byte();
                let other = usize::try_from(rng.below(u64::try_from(buf.len()).unwrap())).unwrap();
                buf[other] = rng.byte();
            }
            _ => {
                let start = starts
                    [usize::try_from(rng.below(u64::try_from(starts.len()).unwrap())).unwrap()];
                *buf[start..].first_chunk_mut().unwrap() = *b"PMJ0";
            }
        }
        let start =
            starts[usize::try_from(rng.below(u64::try_from(starts.len()).unwrap())).unwrap()];
        let random_off =
            usize::try_from(rng.below(u64::try_from(buf.len()).unwrap().checked_add(3).unwrap()))
                .unwrap();
        let far = usize::MAX - usize::try_from(rng.below(64)).unwrap();
        for off in [start, random_off, far] {
            let result = observe(&buf, off);
            assert_eq!(result, ref_decode(&buf, off), "iter={iter} off={off}");
            let slot = match result {
                Ok(_) => 0,
                Err(DecodeError::Short) => 1,
                Err(DecodeError::BadMagic) => 2,
                Err(DecodeError::LenTooBig) => 3,
                Err(DecodeError::BadCrc) => 4,
            };
            seen[slot] = seen[slot].checked_add(1).unwrap();
        }
    }
    assert!(
        seen.iter().all(|count| *count > 100),
        "every outcome class exercised: {seen:?}"
    );
}
