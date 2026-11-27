//! Typed Prepared and Cancel append, uniqueness and replay tests.
//! Slice D will build signed_order, orderType and expiration from one Intent and test
//! their agreement in `prepared_fields_must_match_signed_bytes`.
use super::*;
use pm_codec::sha256;
use pm_types::{IntentId, OrderType, UnixSeconds};

const SIG: &str = "48443b5248f79eee02c8a8d48cf8589d0dc69c270cda13f7061792c975e19d6a262ce34a6c4f8ec55a0e1bf3f4b66008d09a9322f1ba588d2a8fd9f347032c2e1c";
const HASH: &str = "e581c528f2d1ea9d2706b099c400ca7dd836f049a273e78b3541103d3c57d909";

// Public v2_buy_normal_fok_envelope POST envelope, with compact JSON whitespace.
fn signed(order_type: OrderType, expiration: u64) -> Vec<u8> {
    let name = match order_type {
        OrderType::Fok => "FOK",
        OrderType::Fak => "FAK",
        OrderType::Gtd => "GTD",
    };
    concat!(
        r#"{"order":{"salt":123456789012345,"maker":"0x53401B8A61e03C52c0122a50bcDeBa8092af8Fb1","#,
        r#""signer":"0x53401B8A61e03C52c0122a50bcDeBa8092af8Fb1","#,
        r#""tokenId":"12345678900000000000000000000000000000000000000000000000000000000000000000001","#,
        r#""makerAmount":"5500000","takerAmount":"10000000","side":"BUY","expiration":"EXPIRATION","#,
        r#""signatureType":0,"timestamp":"1700000000000","#,
        r#""metadata":"0x0000000000000000000000000000000000000000000000000000000000000000","#,
        r#""builder":"0x0000000000000000000000000000000000000000000000000000000000000000","#,
        r#""signature":"0xSIGNATURE"},"owner":"00000000-0000-4000-8000-000000000001","#,
        r#""orderType":"ORDER_TYPE","deferExec":false,"postOnly":false}"#
    ).replace("SIGNATURE", SIG).replace("ORDER_TYPE", name).replace("EXPIRATION", &expiration.to_string()).into_bytes()
}
fn bytes(s: &str) -> Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
fn prepared(id: u64) -> Prepared {
    typed_prepared(id, OrderType::Fok, 0).unwrap()
}
fn typed_prepared(id: u64, order_type: OrderType, expiration: u64) -> Result<Prepared, J> {
    Prepared::new(
        signed(order_type, expiration),
        UnixSeconds::new(expiration),
        order_type,
        IntentId::new(id).unwrap(),
        bytes(HASH).try_into().unwrap(),
        sha256(&bytes(SIG)),
    )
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
    assert_eq!(w.append_prepared(0, 0, prepared(1)).map(|p| p.seq()), Ok(2));
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
#[test]
fn append_prepared_persists_signed_bytes_and_separate_fields() {
    let (d, mut w) = fresh("typed-fields");
    let id = u64::MAX;
    assert_eq!(
        w.append_prepared(1, 2, prepared(id)).map(|p| p.seq()),
        Ok(2)
    );
    assert_eq!(commit(&mut w), (2, 2));
    let rows = records(&d);
    let (seq, kind, p) = rows.last().unwrap();
    assert_eq!((*seq, *kind), (2, 3));
    let sig = sha256(&bytes(SIG));
    assert_eq!(p.as_slice(),format!("signed_order={}\texpiration=0\torder_type=Fok\tintent_id={id}\torder_hash={HASH}\tsig_sha256={}",hex(&signed(OrderType::Fok, 0)),hex(&sig)).as_bytes());
    let v = decode_prepared(p).unwrap();
    assert_eq!(v.signed_order(), signed(OrderType::Fok, 0));
    assert_eq!(v.expiration(), UnixSeconds::new(0));
    assert_eq!(v.order_type(), OrderType::Fok);
    assert_eq!(v.intent_id(), IntentId::new(id).unwrap());
    assert_eq!(v.order_hash().as_slice(), bytes(HASH));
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
    assert_eq!(w.append_prepared(0, 0, prepared(1)).map(|p| p.seq()), Ok(2));
    assert_eq!(
        w.append_prepared(0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    assert_eq!(commit(&mut w), (2, 2));
    assert_eq!(records(&d).iter().filter(|r| r.1 == 3).count(), 1);
    drop(w);
    let mut w = disk(&d);
    assert_eq!(
        w.append_prepared(0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
    assert!(w.commit().unwrap().is_none());
    assert_eq!(w.append_prepared(0, 0, prepared(2)).map(|p| p.seq()), Ok(3));
}
#[test]
fn replay_decodes_typed_owned_prepared_and_cancel() {
    let (d, mut w) = fresh("typed-replay");
    let cancel = || Cancel::new(Target::OrderId("order".into()), Some(vec![0, 9, 255])).unwrap();
    w.append_prepared(0, 0, prepared(42)).unwrap();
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
    assert_eq!(decode_prepared(p).unwrap(), prepared(42));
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
            Prepared::new(
                vec![0; len],
                UnixSeconds::new(seconds),
                order_type,
                id,
                [0; 32],
                [0; 32]
            ),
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
    assert_eq!(w.append_prepared(0, 0, prepared(1)).map(|p| p.seq()), Ok(2));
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
    let before = snapshot(d);
    assert_eq!(
        Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).err(),
        Some(OpenError::Io(std::io::ErrorKind::InvalidData))
    );
    assert_eq!(snapshot(d), before);
}

#[test]
fn duplicate_durable_intent_refuses_reopen() {
    let (d, w) = fresh("typed-duplicate-durable");
    drop(w);
    let payload = format!("signed_order={}\texpiration=0\torder_type=Fok\tintent_id=9\torder_hash={HASH}\tsig_sha256={}", hex(&signed(OrderType::Fok, 0)), hex(&sha256(&bytes(SIG))));
    assert_eq!(decode_prepared(payload.as_bytes()).unwrap(), prepared(9));
    for seq in [2, 3] {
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
        w.append_prepared(0, 0, typed_prepared(id, ty, exp).unwrap())
            .unwrap();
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
        assert_eq!(typed_prepared(1, ty, exp), Err(J::MalformedRequest));
    }
}

#[test]
fn round_full_leaves_intent_available() {
    let (_d, mut w) = fresh("typed-round-full");
    let max = usize::try_from(MAX_PAYLOAD).unwrap();
    let large = |id| {
        let pad = "x".repeat(max / 2 - 256);
        let body = format!(r#"{{"order":{{"expiration":"0"}},"orderType":"FOK","pad":"{pad}"}}"#);
        Prepared::new(
            body.into_bytes(),
            UnixSeconds::new(0),
            OrderType::Fok,
            IntentId::new(id).unwrap(),
            [1; 32],
            [2; 32],
        )
        .unwrap()
    };
    let mut id = 1;
    loop {
        match w.append_prepared(0, 0, large(id)) {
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
    assert_eq!(
        w.append_prepared(0, 0, large(id)).map(|p| p.seq()),
        Ok(id + 1)
    );
    assert_eq!(
        w.append_prepared(0, 0, prepared(1)).map(|p| p.seq()),
        Err(J::DuplicateIntent)
    );
}

#[test]
fn reopen_recovers_every_prepared_intent() {
    let (d, mut w) = fresh("typed-recover-all");
    for id in [3, 1, 2] {
        w.append_prepared(0, 0, prepared(id)).unwrap();
    }
    w.append_cancel(0, 0, Cancel::new(Target::OrderHash([0; 32]), None).unwrap())
        .unwrap();
    assert_eq!(commit(&mut w), (2, 5));
    drop(w);
    let mut w = disk(&d);
    for id in [1, 2, 3] {
        assert_eq!(
            w.append_prepared(0, 0, prepared(id)).map(|p| p.seq()),
            Err(J::DuplicateIntent)
        );
    }
    assert_eq!(w.append_prepared(0, 0, prepared(4)).map(|p| p.seq()), Ok(6));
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
    let dropped = w.append_prepared(0, 0, prepared(1)).unwrap();
    drop(dropped);
    let old = w.commit().unwrap().unwrap();
    assert!(place.release(&old).unwrap().is_empty());

    let p = w.append_prepared(0, 0, prepared(2)).unwrap();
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
        out.queue(a.append_prepared(0, 0, prepared(1)).unwrap()),
        Err(QueueError::WrongWriter)
    );
    out.queue(b.append_prepared(0, 0, prepared(2)).unwrap())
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
        .queue(w.append_prepared(0, 0, prepared(1)).unwrap())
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
    use pm_types::{InstrumentId, Intent, Price, Qty, Side};
    let intent = |id, kind, seconds| {
        Intent::new(
            IntentId::new(id).unwrap(),
            InstrumentId::new([1; 32]).unwrap(),
            Side::Buy,
            Price::from_decimal_str("0.55").unwrap(),
            Qty::from_decimal_str("10").unwrap(),
            kind,
            UnixSeconds::new(seconds),
        )
        .unwrap()
    };
    let fok = String::from_utf8(signed(OrderType::Fok, 0)).unwrap();
    let gtd = fok
        .replace("FOK", "GTD")
        .replace(r#""expiration":"0""#, r#""expiration":"123""#);
    let (_d, mut writer) = fresh("signed-fields");
    let mut out = writer.outbox();
    let hash = bytes(HASH).try_into().unwrap();
    let sig = sha256(&bytes(SIG));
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
        (format!("{fok}x"), OrderType::Fok, 0),
    ] {
        let i = intent(1, kind, seconds);
        assert_eq!(
            Prepared::from_intent(i, body.as_bytes().to_vec(), hash, sig),
            Err(J::MalformedRequest)
        );
        let bypass =
            Prepared::new(body.into_bytes(), i.expiration(), kind, i.id(), hash, sig).unwrap();
        assert_eq!(
            writer.append_prepared(0, 0, bypass).map(|p| p.seq()),
            Err(J::MalformedRequest)
        );
    }
    assert!(writer.commit().unwrap().is_none());
    for (seq, i, body) in [
        (2, intent(1, OrderType::Fok, 0), fok),
        (3, intent(2, OrderType::Gtd, 123), gtd),
    ] {
        let record = Prepared::from_intent(i, body.as_bytes().to_vec(), hash, sig).unwrap();
        assert_eq!(record.intent_id(), i.id());
        let pending = writer.append_prepared(0, 0, record).unwrap();
        assert_eq!(pending.seq(), seq);
        out.queue(pending).unwrap();
        let permits = out.release(&writer.commit().unwrap().unwrap()).unwrap();
        assert_eq!(permits.len(), 1);
        let (actual, _, _, request) = permits.into_iter().next().unwrap().into_request();
        assert_eq!(actual, seq);
        assert_eq!(request, body.as_bytes());
    }
}
