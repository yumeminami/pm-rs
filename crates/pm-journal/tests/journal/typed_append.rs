//! Typed Prepared and Cancel append, uniqueness and replay tests.
use super::*;
use pm_codec::sha256;
use pm_risk::{Hold, Reservation};
use pm_types::{Intent, IntentId, OrderType, PlaceOrder, Side, UnixSeconds};
#[path = "../common/prepared.rs"]
mod fixtures;
use fixtures::*;
const HASH: &str = "e581c528f2d1ea9d2706b099c400ca7dd836f049a273e78b3541103d3c57d909";
fn append(
    w: &mut Writer,
    utc: u64,
    mono: u64,
    (p, r): (Prepared, Reservation),
) -> Result<pm_journal::Pending<PlaceOrder>, J> {
    w.append_prepared(utc, mono, p, &r)
}
fn raw(body: &[u8], kind: OrderType, seconds: u64, id: u64, hash: [u8; 32]) -> Result<Prepared, J> {
    let payload=format!("signed_order={}\texpiration={seconds}\torder_type={kind:?}\tintent_id={id}\torder_hash={}\tsig_sha256={}",hex(body),hex(&hash),hex(&sha256(&bytes(SIG))));
    decode_prepared(payload.as_bytes())
}
fn disk(d: &Dir) -> Writer {
    Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk)
        .unwrap()
        .0
}
fn records(d: &Dir) -> Vec<(u64, u16, Vec<u8>)> {
    let data = fs::read(d.0.join(SEG)).unwrap();
    let mut rest = data.as_slice();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let r = decode_at(rest, 0).unwrap();
        out.push((r.header.seq, r.header.kind, r.payload.to_vec()));
        rest = rest.get(r.total_len()..).unwrap();
    }
    out
}

#[test]
fn generic_append_still_rejects_prepared_and_cancel() {
    let (d, mut w) = fresh("typed-generic");
    let before = snapshot(&d);
    for k in [3, 8] {
        assert_eq!(w.append(k, 0, 0, b""), Err(J::WrongKind));
    }
    assert!(w.commit().unwrap().is_none());
    assert_eq!(snapshot(&d), before);
    assert_eq!(append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()), Ok(2));
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
#[test]
fn append_prepared_persists_signed_bytes_and_separate_fields() {
    let (d, mut w) = fresh("typed-fields");
    let id = u64::MAX;
    assert_eq!(append(&mut w, 1, 2, prepared(id)).map(|p| p.seq()), Ok(2));
    assert_eq!(commit(&mut w), (2, 2));
    let rows = records(&d);
    let (seq, kind, p) = rows.last().unwrap();
    assert_eq!((*seq, *kind), (2, 3));
    let hash = hex(&sha256(&id.to_be_bytes()));
    let sig = sha256(&bytes(SIG));
    assert_eq!(p.as_slice(),format!("signed_order={}\texpiration=0\torder_type=Fok\tintent_id={id}\torder_hash={hash}\tsig_sha256={}",hex(&signed(OrderType::Fok, 0)),hex(&sig)).as_bytes());
    let v = decode_prepared(p).unwrap();
    assert_eq!(v.signed_order(), signed(OrderType::Fok, 0));
    assert_eq!(v.expiration(), UnixSeconds::new(0));
    assert_eq!(v.order_type(), OrderType::Fok);
    assert_eq!(v.intent_id(), IntentId::new(id).unwrap());
    assert_eq!(hex(v.order_hash()), hash);
    assert_eq!(v.sig_sha256(), &sig);
}
#[test]
fn append_cancel_round_trips_target_and_request() {
    let (d, mut w) = fresh("typed-cancel");
    let id = "é".repeat(64);
    assert_eq!(
        Cancel::new(Target::OrderId(format!("{id}x")), None),
        Err(J::MalformedRequest)
    );
    let hash = || Target::OrderHash([0xab; 32]);
    let cancel = |t, r| Cancel::new(t, r).unwrap();
    for (seq, v) in [
        (2, cancel(hash(), None)),
        (3, cancel(hash(), Some(vec![]))),
        (4, cancel(Target::OrderId(id.clone()), Some(vec![9, 255]))),
    ] {
        assert_eq!(w.append_cancel(0, 0, v).map(|p| p.seq()), Ok(seq));
    }
    assert_eq!(commit(&mut w), (2, 4));
    let rows = records(&d);
    let hash_field = format!("order_hash=0x{}", "ab".repeat(32));
    for ((seq, k, p), (expected, wire, value)) in rows.iter().skip(1).zip([
        (2, hash_field.clone(), cancel(hash(), None)),
        (
            3,
            format!("{hash_field}\trequest="),
            cancel(hash(), Some(vec![])),
        ),
        (
            4,
            format!("order_id={}\trequest=09ff", hex(id.as_bytes())),
            cancel(Target::OrderId(id), Some(vec![9, 255])),
        ),
    ]) {
        assert_eq!((*seq, *k), (expected, 8));
        assert_eq!(p, wire.as_bytes());
        assert_eq!(decode_cancel(p).unwrap(), value);
    }
}
#[test]
fn append_prepared_rejects_duplicate_intent() {
    let (d, mut w) = fresh("typed-duplicate");
    assert_eq!(append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()), Ok(2));
    assert_eq!(
        append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    assert_eq!(commit(&mut w), (2, 2));
    assert_eq!(records(&d).iter().filter(|r| r.1 == 3).count(), 1);
    drop(w);
    let mut w = disk(&d);
    assert_eq!(
        append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    assert!(w.commit().unwrap().is_none());
    assert_eq!(append(&mut w, 0, 0, prepared(2)).map(|p| p.seq()), Ok(3));
}
#[test]
fn replay_decodes_typed_owned_prepared_and_cancel() {
    let (d, mut w) = fresh("typed-replay");
    let cancel = || Cancel::new(Target::OrderId("order".into()), Some(vec![0, 9, 255])).unwrap();
    append(&mut w, 0, 0, prepared(42)).unwrap();
    w.append_cancel(0, 0, cancel()).unwrap();
    assert_eq!(commit(&mut w), (2, 3));
    drop(w);
    let _writer = disk(&d);
    let rows = records(&d);
    let mut durable = rows.iter().skip(1);
    let (seq, kind, p) = durable.next().unwrap();
    assert_eq!((*seq, *kind), (2, 3));
    let (seq, kind, c) = durable.next().unwrap();
    assert_eq!((*seq, *kind), (3, 8));
    assert!(durable.next().is_none());
    assert_eq!(decode_prepared(p).unwrap(), prepared(42).0);
    assert_eq!(decode_cancel(c).unwrap(), cancel());
}
#[test]
fn typed_append_malformed_consumes_no_seq() {
    let (d, mut w) = fresh("typed-malformed");
    let before = snapshot(&d);
    let max = usize::try_from(MAX_PAYLOAD).unwrap();
    let id = IntentId::new(1).unwrap();
    for (len, order_type, seconds) in [
        (0, OrderType::Fak, 0),
        (1, OrderType::Gtd, 0),
        (1, OrderType::Fak, 1),
        (1, OrderType::Fok, 1),
        (max, OrderType::Fak, 0),
    ] {
        assert_eq!(
            raw(&vec![0; len], order_type, seconds, id.get(), [0; 32]),
            Err(J::MalformedRequest)
        );
    }
    let digest = "ab".repeat(32);
    let valid = format!("signed_order=ff\texpiration=0\torder_type=Fak\tintent_id=1\torder_hash={digest}\tsig_sha256={digest}");
    assert!(decode_prepared(valid.as_bytes()).is_ok());
    for (field, invalid) in [
        ("intent_id=1", "intent_id=0"),
        ("intent_id=1", "intent_id="),
        ("intent_id=1", "intent_id=0001"),
        ("expiration=0", "expiration=00"),
        ("intent_id=1", "intent_id=1\tintent_id=2"),
        ("intent_id=1", "intent_id=1\textra=x"),
        ("intent_id=1", "intent_id=+1"),
        ("intent_id=1", "intent_id=18446744073709551616"),
        ("order_type=Fak", "order_type=GTC"),
        ("signed_order=ff", "signed_order=fff"),
        ("signed_order=ff", "signed_order=FF"),
        ("signed_order=ff", "signed_order=fg"),
    ] {
        assert_eq!(
            decode_prepared(valid.replace(field, invalid).as_bytes()),
            Err(J::MalformedRequest)
        );
    }
    assert_eq!(
        Cancel::new(Target::OrderHash([0; 32]), Some(vec![0; max])),
        Err(J::MalformedRequest)
    );
    assert!(w.commit().unwrap().is_none());
    assert_eq!(snapshot(&d), before);
    assert_eq!(append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()), Ok(2));
}
#[test]
fn malformed_durable_prepared_refuses_reopen() {
    let (d, w) = fresh("typed-invalid-durable");
    drop(w);
    tail_record(&d, 2, 3, b"intent_id=ff");
    assert_invalid_disk(&d);
}
fn tail_record(d: &Dir, seq: u64, kind: u16, payload: &[u8]) {
    let mut frame = Vec::new();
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
        &mut frame,
    )
    .unwrap();
    tail(d, &frame);
}
fn assert_invalid_disk(d: &Dir) {
    // Even a qualifying EOF tear cannot bypass validation of the kept prefix.
    for suffix in [b"".as_slice(), b"PM"] {
        tail(d, suffix);
        let before = snapshot(d);
        assert_eq!(
            Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).err(),
            Some(OpenError::Io(std::io::ErrorKind::InvalidData))
        );
        assert_eq!(snapshot(d), before);
    }
}

#[test]
fn duplicate_durable_intent_refuses_reopen() {
    let (d, w) = fresh("typed-duplicate-durable");
    drop(w);
    for seq in [2u64, 3] {
        let hash = hex(&sha256(&seq.to_be_bytes()));
        let payload = format!("signed_order={}\texpiration=0\torder_type=Fok\tintent_id=9\torder_hash={hash}\tsig_sha256={}", hex(&signed(OrderType::Fok, 0)), hex(&sha256(&bytes(SIG))));
        tail_record(&d, seq, 3, payload.as_bytes());
    }
    assert_invalid_disk(&d);
}

#[test]
fn malformed_durable_cancel_refuses_reopen() {
    let (d, w) = fresh("typed-invalid-cancel");
    drop(w);
    tail_record(&d, 2, 8, b"order_id=");
    assert_invalid_disk(&d);
}

#[test]
fn invalid_prepared_refuses_acknowledged_cut() {
    let (d, w) = fresh("typed-invalid-cut");
    drop(w);
    tail_record(&d, 2, 3, b"intent_id=ff");
    tail(&d, b"torn");
    let before = snapshot(&d);
    let ack = OperatorAck::new("recover torn tail").unwrap();
    assert_eq!(
        Writer::open_acknowledged(&d.0, 7, ack).err(),
        Some(OpenError::Io(std::io::ErrorKind::InvalidData))
    );
    assert!(!d.0.join("backup").exists());
    assert_eq!(snapshot(&d), before);
}

#[test]
fn order_type_boundaries_survive_reopen() {
    use OrderType::*;
    let cases = [
        (1, Gtd, 1),
        (2, Gtd, u64::MAX),
        (3, Fok, 0),
        (4, Fak, 0),
        (5, Gtd, 1_700_003_600),
    ];
    let (d, mut w) = fresh("typed-boundaries");
    for (id, ty, exp) in cases {
        append(&mut w, 0, 0, typed_prepared(id, ty, exp)).unwrap();
    }
    assert_eq!(commit(&mut w), (2, 6));
    drop(w);
    let _writer = disk(&d);
    let mut decoded = Vec::new();
    for (_, kind, payload) in records(&d).into_iter().skip(1) {
        assert_eq!(kind, 3);
        let value = decode_prepared(&payload).unwrap();
        assert_eq!(value, decode_prepared(&payload).unwrap());
        let ty = value.order_type();
        let exp = value.expiration().seconds();
        assert_eq!(value.signed_order(), signed(ty, exp));
        decoded.push((value.intent_id().get(), ty, exp));
    }
    assert_eq!(decoded, cases);
    for (ty, exp) in [(Gtd, 0), (Fok, 1), (Fak, u64::MAX)] {
        assert_eq!(
            raw(&signed(ty, exp), ty, exp, 1, [0; 32]),
            Err(J::MalformedRequest)
        );
    }
}

#[test]
fn round_full_leaves_intent_available() {
    let (_d, mut w) = fresh("typed-round-full");
    let max = usize::try_from(MAX_PAYLOAD).unwrap();
    let large = |id| {
        let pad = "x".repeat(max / 2 - 1024);
        let body = String::from_utf8(signed(OrderType::Fok, 0)).unwrap();
        let body = body.replacen('{', &format!(r#"{{"pad":"{pad}","#), 1);
        fixture(
            intent(id, OrderType::Fok, 0),
            body.into_bytes(),
            sha256(&id.to_be_bytes()),
        )
    };
    let mut id = 1;
    loop {
        match append(&mut w, 0, 0, large(id)) {
            Ok(_) => id += 1,
            result => {
                assert_eq!(result.map(|p| p.seq()), Err(J::RoundFull));
                break;
            }
        }
        assert!(id <= 2 + MAX_ROUND_BYTES / u64::from(MAX_PAYLOAD / 2));
    }
    assert!(id > 1);
    assert_eq!(commit(&mut w), (2, id));
    assert_eq!(append(&mut w, 0, 0, large(id)).map(|p| p.seq()), Ok(id + 1));
    assert_eq!(
        append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
}

#[test]
fn reopen_recovers_every_prepared_intent() {
    let (d, mut w) = fresh("typed-recover-all");
    for id in [3, 1, 2] {
        append(&mut w, 0, 0, prepared(id)).unwrap();
    }
    w.append_cancel(0, 0, Cancel::new(Target::OrderHash([0; 32]), None).unwrap())
        .unwrap();
    assert_eq!(commit(&mut w), (2, 5));
    drop(w);
    let mut w = disk(&d);
    for id in [1, 2, 3] {
        assert_eq!(
            append(&mut w, 0, 0, prepared(id)).map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
    }
    assert_eq!(append(&mut w, 0, 0, prepared(4)).map(|p| p.seq()), Ok(6));
}

#[test]
fn cancel_rejects_malformed_targets_and_fields() {
    let h = "ab".repeat(32);
    let target = format!("order_hash=0x{h}");
    assert_eq!(
        Cancel::new(Target::OrderId(String::new()), None),
        Err(J::MalformedRequest)
    );
    for payload in [
        format!("order_hash={h}"),
        format!("order_hash=0X{h}"),
        format!("order_hash=0x{}", h.to_uppercase()),
        format!("{target}\torder_id=61"),
        "order_id=".into(),
        format!("{target}\textra=1"),
        format!("{target}\t{target}"),
        format!("{target}\tjunk"),
        format!("{target}junk"),
    ] {
        assert_eq!(
            decode_cancel(payload.as_bytes()),
            Err(J::MalformedRequest),
            "{payload}"
        );
    }
}

#[test]
fn permits_require_their_durable_round() {
    use pm_types::{CancelOrder, PlaceOrder};
    let (_d, mut w) = fresh("durable-permits");
    let mut place = w.outbox::<PlaceOrder>();
    let mut cancel = w.outbox::<CancelOrder>();
    let dropped = append(&mut w, 0, 0, prepared(1)).unwrap();
    drop(dropped);
    let old = w.commit().unwrap().unwrap();
    assert!(place.release(&old).unwrap().is_empty());

    let p = append(&mut w, 0, 0, prepared(2)).unwrap();
    let seq = p.seq();
    w.outbox().queue(p).unwrap();
    assert!(place.release(&old).unwrap().is_empty());
    let body = vec![0, 255, 1];
    for request in [Some(body.clone()), None] {
        let record = Cancel::new(Target::OrderId("order".into()), request).unwrap();
        cancel
            .queue(w.append_cancel(0, 0, record).unwrap())
            .unwrap();
    }
    let committed = w.commit().unwrap().unwrap();
    let [permit] = place.release(&committed).unwrap().try_into().ok().unwrap();
    let (actual, digest, _, bytes) = permit.into_request();
    assert_eq!(actual, seq);
    assert_eq!(digest.as_bytes(), &sha256(&signed(OrderType::Fok, 0)));
    assert_eq!(bytes, signed(OrderType::Fok, 0));
    assert!(w
        .outbox::<PlaceOrder>()
        .release(&committed)
        .unwrap()
        .is_empty());
    let permits = cancel.release(&committed).unwrap();
    assert_eq!(permits.len(), 2);
    for (p, (seq, expected)) in permits.into_iter().zip([(4, body), (5, vec![])]) {
        let (actual, digest, _, bytes) = p.into_request();
        assert_eq!(actual, seq);
        assert_eq!(digest.as_bytes(), &sha256(&expected));
        assert_eq!(bytes, expected);
    }
}

#[test]
fn release_wrong_writer_refused() {
    let (_da, mut a) = fresh("permit-a");
    let (_db, mut b) = fresh("permit-b");
    let mut out = b.outbox();
    assert_eq!(
        out.queue(append(&mut a, 0, 0, prepared(1)).unwrap()),
        Err(QueueError::WrongWriter)
    );
    out.queue(append(&mut b, 0, 0, prepared(2)).unwrap())
        .unwrap();
    assert!(matches!(
        out.release(&a.commit().unwrap().unwrap()),
        Err(ReleaseError::WrongWriter)
    ));
    assert_eq!(out.release(&b.commit().unwrap().unwrap()).unwrap().len(), 1);
}

#[test]
fn reopen_decodes_without_issuing_permits() {
    let (d, mut w) = fresh("permit-reopen");
    w.outbox()
        .queue(append(&mut w, 0, 0, prepared(1)).unwrap())
        .unwrap();
    let old = w.commit().unwrap().unwrap();
    drop(w);
    let mut w = disk(&d);
    let rows = records(&d);
    assert_eq!(
        decode_prepared(&rows.last().unwrap().2)
            .unwrap()
            .signed_order(),
        signed(OrderType::Fok, 0)
    );
    let mut out = w.outbox::<pm_types::PlaceOrder>();
    assert!(matches!(out.release(&old), Err(ReleaseError::WrongWriter)));
    w.append(6, 0, 0, b"").unwrap();
    assert!(out
        .release(&w.commit().unwrap().unwrap())
        .unwrap()
        .is_empty());
}

#[test]
fn prepared_fields_must_match_signed_bytes() {
    let fok = String::from_utf8(signed(OrderType::Fok, 0)).unwrap();
    let gtd = fok
        .replace("FOK", "GTD")
        .replace(r#""expiration":"0""#, r#""expiration":"123""#);
    let (_d, mut writer) = fresh("signed-fields");
    let mut out = writer.outbox();
    let hash = bytes(HASH).try_into().unwrap();
    let gtc = String::from_utf8(signed(OrderType::Fok, 1700003600))
        .unwrap()
        .replace("FOK", "GTC");
    for (body, kind, seconds) in [
        (fok.replace("FOK", "GTC"), OrderType::Fak, 0),
        (fok.clone(), OrderType::Gtd, 123),
        // Only orderType differs (FOK vs FAK).
        (fok.clone(), OrderType::Fak, 0),
        // Only expiration differs (123 vs 124).
        (gtd.clone(), OrderType::Gtd, 124),
        ("garbage".into(), OrderType::Fok, 0),
        (r#"{"orderType":"FOK"}"#.into(), OrderType::Fok, 0),
        (fok.replace("orderType", "other"), OrderType::Fok, 0),
        (fok.replace("expiration", "other"), OrderType::Fok, 0),
        (
            fok.replace(r#""FOK""#, r#""FOK","orderType":"FOK""#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(
                r#""expiration":"0""#,
                r#""expiration":"0","expiration":"0""#,
            ),
            OrderType::Fok,
            0,
        ),
        (gtc.clone(), OrderType::Fok, 0),
        (gtc.clone(), OrderType::Fak, 0),
        (gtc.clone(), OrderType::Gtd, 123),
        (gtc.clone(), OrderType::Gtd, 124),
        (gtc, OrderType::Gtd, 1700003600),
        (gtd.replace(r#""123""#, r#""0123""#), OrderType::Gtd, 123),
        (
            fok.replace(r#""FOK""#, r#""FOK","order\u0054ype":"GTC""#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(r#""FOK""#, r#""FOK","ORDERTYPE":"FOK""#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(r#""BUY""#, r#""BUY","side":"SELL""#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(r#""BUY""#, r#""BUY","SIDE":"BUY""#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(
                r#""signatureType":0"#,
                r#""signatureType":0,"signatureType":3"#,
            ),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(r#""signatureType":0"#, r#""signatureType":2"#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(r#""signatureType":0"#, r#""signatureType":3"#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(r#""signatureType":0"#, r#""signatureType":"0""#),
            OrderType::Fok,
            0,
        ),
        (fok.replace(r#""BUY""#, r#""SELL""#), OrderType::Fok, 0),
        (fok.replace("5500000", "05500000"), OrderType::Fok, 0),
        (fok.replace("10000000\",", "10000001\","), OrderType::Fok, 0),
        (
            fok.replace(r#""salt":"#, r#""extra":{"a":1,"\u0061":2},"salt":"#),
            OrderType::Fok,
            0,
        ),
        (
            fok.replace(
                "false",
                &format!("{}0{}", r#"{"x":"#.repeat(70), "}".repeat(70)),
            ),
            OrderType::Fok,
            0,
        ),
        (format!("{fok}x"), OrderType::Fok, 0),
    ] {
        let i = intent(1, kind, seconds);
        refuses(&mut writer, i, &body, hash);
    }
    for (side, price, size) in [
        (Side::Buy, "0.55", "1000"),
        (Side::Sell, "0.99", "10"),
        (Side::Buy, "0.01", "5"),
    ] {
        refuses(
            &mut writer,
            economics(1, OrderType::Fok, 0, side, price, size),
            &fok,
            hash,
        );
    }
    assert!(writer.commit().unwrap().is_none());
    for (seq, i, body) in [
        (
            2,
            intent(1, OrderType::Fok, 0),
            fok.replace("FOK", r"F\u004fK"),
        ),
        (3, intent(2, OrderType::Gtd, 123), gtd),
    ] {
        let (record, r) = fixture(i, body.as_bytes().to_vec(), sha256(body.as_bytes()));
        assert_eq!(record.intent_id(), i.id());
        let pending = writer.append_prepared(0, 0, record, &r).unwrap();
        assert_eq!(pending.seq(), seq);
        out.queue(pending).unwrap();
        let permits = out.release(&writer.commit().unwrap().unwrap()).unwrap();
        assert_eq!(permits.len(), 1);
        let (actual, _, _, request) = permits.into_iter().next().unwrap().into_request();
        assert_eq!(actual, seq);
        assert_eq!(request, body.as_bytes());
    }
}

#[test]
fn envelope_pairs_scheme_with_whole_signature_length_and_digest() {
    let i = intent(1, OrderType::Fok, 0);
    let reservation = reservation(i);
    let original = String::from_utf8(signed(OrderType::Fok, 0)).unwrap();
    for scheme in [0, 1, 2, 3, 4] {
        for length in [0, 64, 65, 66, 316, 317, 318] {
            // This layer checks framing and economics; signature cryptography
            // is exercised against Python in pm-engine/tests/vectors.rs.
            let signature = vec![0xab; length];
            let body = original
                .replace(
                    r#""signatureType":0"#,
                    &format!(r#""signatureType":{scheme}"#),
                )
                .replace(SIG, &hex(&signature))
                .into_bytes();
            let expected = (scheme == 0 && length == 65) || (scheme == 3 && length == 317);
            assert_eq!(
                Prepared::from_intent(i, &reservation, body.clone(), [1; 32], sha256(&signature))
                    .is_ok(),
                expected,
                "scheme={scheme} length={length}"
            );
            assert!(Prepared::from_intent(i, &reservation, body, [1; 32], [0; 32]).is_err());
        }
    }
}

fn refuses(w: &mut Writer, i: Intent, body: &str, hash: [u8; 32]) {
    let r = reservation(i);
    assert_eq!(
        Prepared::from_intent(i, &r, body.as_bytes().to_vec(), hash, sha256(&bytes(SIG))),
        Err(J::MalformedRequest)
    );
    let decoded = raw(
        body.as_bytes(),
        i.order_type(),
        i.expiration().seconds(),
        i.id().get(),
        hash,
    )
    .unwrap();
    assert_eq!(
        w.append_prepared(0, 0, decoded, &r).map(|p| p.seq()),
        Err(J::MalformedRequest)
    );
}
#[test]
fn permit_requires_live_reservation() {
    let (_d, mut w) = fresh("live-reservation");
    let i = intent(1, OrderType::Fok, 0);
    let mut spent = reservation(i);
    spent.apply(Hold::Cash(pm_types::Micros::new(1))).unwrap();
    for r in [reservation(intent(2, OrderType::Fok, 0)), spent] {
        assert_eq!(
            Prepared::from_intent(i, &r, signed(OrderType::Fok, 0), [1; 32], [0; 32]),
            Err(J::Reservation)
        );
        let (p, _original) = prepared(1);
        assert_eq!(
            w.append_prepared(0, 0, p, &r).map(|p| p.seq()),
            Err(J::Reservation)
        );
    }
    let sell = economics(3, OrderType::Fok, 0, Side::Sell, "0.55", "10");
    let sell_body = String::from_utf8(signed(OrderType::Fok, 0))
        .unwrap()
        .replace(r#""side":"BUY""#, r#""side":"SELL""#)
        .replace(
            r#""makerAmount":"5500000","takerAmount":"10000000""#,
            r#""makerAmount":"10000000","takerAmount":"5500000""#,
        )
        .into_bytes();
    let (p, mut r) = fixture(sell, sell_body.clone(), [3; 32]);
    r.apply(Hold::Shares(Some(pm_types::Qty::new(1).unwrap())))
        .unwrap();
    assert_eq!(
        Prepared::from_intent(sell, &r, sell_body, [3; 32], [0; 32]),
        Err(J::Reservation)
    );
    assert_eq!(
        w.append_prepared(0, 0, p, &r).map(|p| p.seq()),
        Err(J::Reservation)
    );
    // Same IntentId, different economics: the borrowed reservation must match the
    // caller's Intent, not only the id stored on Prepared.
    let same_id_sell = economics(1, OrderType::Fok, 0, Side::Sell, "0.55", "10");
    let buy_r = reservation(intent(1, OrderType::Fok, 0));
    assert_eq!(
        Prepared::from_intent(
            same_id_sell,
            &buy_r,
            signed(OrderType::Fok, 0),
            [1; 32],
            [0; 32],
        ),
        Err(J::Reservation)
    );
    assert!(w.commit().unwrap().is_none());
}
#[test]
fn duplicate_hash_refused_across_intents_and_reopen() {
    let (d, mut w) = fresh("duplicate-hash");
    let hash = bytes(HASH).try_into().unwrap();
    let entry = |id| {
        fixture(
            intent(id, OrderType::Fok, 0),
            signed(OrderType::Fok, 0),
            hash,
        )
    };
    append(&mut w, 0, 0, entry(1)).unwrap();
    assert_eq!(
        append(&mut w, 0, 0, entry(2)).map(|p| p.seq()),
        Err(J::DuplicateHash)
    );
    assert_eq!(commit(&mut w), (2, 2));
    drop(w);
    let mut w = disk(&d);
    assert_eq!(
        append(&mut w, 0, 0, entry(2)).map(|p| p.seq()),
        Err(J::DuplicateHash)
    );
    drop(w);
    let payload = String::from_utf8(records(&d).pop().unwrap().2)
        .unwrap()
        .replace("intent_id=1", "intent_id=2");
    tail_record(&d, 3, 3, payload.as_bytes());
    assert_invalid_disk(&d);
}

pub(super) fn held_fixture(id: u64) -> (Prepared, Reservation) {
    fixtures::prepared(id)
}

#[test]
fn token_and_signature_digest_must_match_the_reserved_request() {
    let i = intent(77, OrderType::Fok, 0);
    let r = reservation(i);
    let body = String::from_utf8(signed(OrderType::Fok, 0)).unwrap();
    let wrong_token = body.replace(
        "12345678900000000000000000000000000000000000000000000000000000000000000000001",
        "1234",
    );
    assert_eq!(
        Prepared::from_intent(
            i,
            &r,
            wrong_token.into_bytes(),
            [0; 32],
            sha256(&bytes(SIG))
        ),
        Err(J::MalformedRequest)
    );
    assert_eq!(
        Prepared::from_intent(i, &r, body.into_bytes(), [0; 32], [0; 32]),
        Err(J::MalformedRequest)
    );
}

#[test]
fn private_prepared_persists_only_receipt_and_releases_exact_bytes_once() {
    let (d, mut w) = fresh("private-prepared");
    w.append(6, 0, 0, b"prior").unwrap();
    let old = w.commit().unwrap().unwrap();
    let intent = intent(1, OrderType::Fok, 0);
    let r = reservation(intent);
    let body = signed(OrderType::Fok, 0);
    let p = PrivatePrepared::from_intent(intent, &r, body.clone(), [7; 32], sha256(&bytes(SIG)))
        .unwrap();
    let receipt = p.receipt().clone();
    let pending = w.append_private_prepared(0, 0, p, &r).unwrap();
    let seq = pending.seq();
    let mut out = w.outbox::<PlaceOrder>();
    out.queue(pending).unwrap();
    assert!(out.release(&old).unwrap().is_empty());
    let proof = w.commit().unwrap().unwrap();
    let (actual, digest, _, request) = out.release(&proof).unwrap().pop().unwrap().into_request();
    assert_eq!(actual, seq);
    assert_eq!(digest.as_bytes(), receipt.request_sha256());
    assert_eq!(receipt.request_len(), u64::try_from(body.len()).unwrap());
    assert_eq!(request, body);
    assert!(out.release(&proof).unwrap().is_empty());
    let rows = records(&d);
    let payload = &rows.last().unwrap().2;
    assert_eq!(decode_prepared_receipt(payload).unwrap(), receipt);
    let text = String::from_utf8(payload.clone()).unwrap();
    for secret in [
        SIG.to_owned(),
        hex(SIG.as_bytes()),
        "00000000-0000-4000-8000-000000000001".into(),
        hex(b"00000000-0000-4000-8000-000000000001"),
    ] {
        assert!(!text.contains(&secret));
    }
    assert!(decode_prepared(payload).is_err());
    drop(out);
    drop(w);
    let mut w = disk(&d);
    assert_eq!(
        append(&mut w, 0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    w.append(6, 0, 0, b"later").unwrap();
    assert!(w
        .outbox::<PlaceOrder>()
        .release(&w.commit().unwrap().unwrap())
        .unwrap()
        .is_empty());
}

#[test]
fn private_receipt_rejects_ambiguous_or_unbounded_fields() {
    let valid = format!("private=1\trequest_sha256={}\trequest_len=900\texpiration=0\torder_type=Fok\tintent_id=1\torder_hash={}\tsig_sha256={}", "01".repeat(32), "02".repeat(32), "03".repeat(32));
    assert!(decode_prepared_receipt(valid.as_bytes()).is_ok());
    for (from, to) in [
        ("private=1", "private=2"),
        ("private=1", "private=1\tprivate=1"),
        ("private=1", "private=1\tunknown=x"),
        ("request_len=900", "request_len=0"),
        ("request_len=900", "request_len=65537"),
        ("request_len=900", "request_len=0900"),
        ("expiration=0", "expiration=1"),
        ("intent_id=1", "intent_id=0"),
        ("order_type=Fok", "order_type=Gtd"),
        ("sig_sha256=03", "sig_sha256=0x03"),
    ] {
        assert!(decode_prepared_receipt(valid.replace(from, to).as_bytes()).is_err());
    }
    assert!(
        decode_prepared_receipt(valid.replace(&"03".repeat(32), &"00".repeat(32)).as_bytes())
            .is_err()
    );
}

#[test]
fn post_only_receipt_survives_reopen_without_reissuing_authority() {
    let (d, mut w) = fresh("post-only-reopen");
    let intent = intent(1, OrderType::Gtd, 2_000_000_000);
    let r = reservation(intent);
    let body = String::from_utf8(signed(OrderType::Gtd, 2_000_000_000))
        .unwrap()
        .replace("\"postOnly\":false", "\"postOnly\":true")
        .into_bytes();
    let prepared = |intent, hash| {
        PrivatePrepared::from_submission(
            pm_oms::Submission::new(intent, true).unwrap(),
            &reservation(intent),
            body.clone(),
            hash,
            sha256(&bytes(SIG)),
        )
        .unwrap()
    };
    let p = prepared(intent, [7; 32]);
    assert!(p.receipt().post_only());
    w.append_private_prepared(0, 0, p, &r).unwrap();
    w.commit().unwrap().unwrap();
    drop(w);
    let rows = records(&d);
    let payload = &rows.last().unwrap().2;
    assert!(payload.starts_with(b"private=2\t"));
    assert!(decode_prepared_receipt(payload).unwrap().post_only());
    let mut w = disk(&d);
    assert_eq!(
        w.append_private_prepared(0, 0, prepared(intent, [8; 32]), &r)
            .map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    let second = fixtures::intent(2, OrderType::Gtd, 2_000_000_000);
    assert_eq!(
        w.append_private_prepared(0, 0, prepared(second, [7; 32]), &reservation(second))
            .map(|p| p.seq()),
        Err(J::DuplicateHash)
    );
    w.append(6, 0, 0, b"later").unwrap();
    let proof = w.commit().unwrap().unwrap();
    assert!(w.outbox::<PlaceOrder>().release(&proof).unwrap().is_empty());
}

#[test]
fn post_only_receipt_requires_canonical_version_flag_and_compatible_lifetime() {
    let valid = format!("private=2\trequest_sha256={}\trequest_len=900\texpiration=2000000000\torder_type=Gtd\tintent_id=1\torder_hash={}\tsig_sha256={}\tpost_only=1", "01".repeat(32), "02".repeat(32), "03".repeat(32));
    assert!(decode_prepared_receipt(valid.as_bytes())
        .unwrap()
        .post_only());
    for (from, to) in [
        ("private=2", "private=1"),
        ("private=2", "private=02"),
        ("private=2", "private=3"),
        ("\tpost_only=1", ""),
        ("post_only=1", "post_only=0"),
        ("post_only=1", "post_only=true"),
        ("post_only=1", "post_only=01"),
        ("post_only=1", "post_only=1\tpost_only=1"),
        ("post_only=1", "post_only=1\tunknown=1"),
        (
            "expiration=2000000000\torder_type=Gtd",
            "expiration=0\torder_type=Fok",
        ),
        (
            "expiration=2000000000\torder_type=Gtd",
            "expiration=0\torder_type=Fak",
        ),
    ] {
        assert!(
            decode_prepared_receipt(valid.replace(from, to).as_bytes()).is_err(),
            "accepted {to}"
        );
    }
    let old = valid
        .replace("private=2", "private=1")
        .replace("\tpost_only=1", "");
    assert!(!decode_prepared_receipt(old.as_bytes()).unwrap().post_only());
}
