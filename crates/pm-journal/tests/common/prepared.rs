//! Signed order and live reservation fixtures shared by append and I/O failure tests.
use super::Prepared;
use pm_codec::sha256;
use pm_risk::{reserve, Reservation, RiskDecision};
use pm_types::{InstrumentId, Intent, IntentId, OrderType, Price, Qty, Side, UnixSeconds};
pub(super) const SIG: &str = "48443b5248f79eee02c8a8d48cf8589d0dc69c270cda13f7061792c975e19d6a262ce34a6c4f8ec55a0e1bf3f4b66008d09a9322f1ba588d2a8fd9f347032c2e1c";

// Public v2_buy_normal_fok_envelope POST envelope, with compact JSON whitespace.
pub(super) fn signed(order_type: OrderType, expiration: u64) -> Vec<u8> {
    let name = match order_type {
        OrderType::Fok => "FOK",
        OrderType::Fak => "FAK",
        OrderType::Gtd => "GTD",
        OrderType::Gtc => "GTC",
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
pub(super) fn bytes(s: &str) -> Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
pub(super) fn economics(
    id: u64,
    kind: OrderType,
    seconds: u64,
    side: Side,
    price: &str,
    size: &str,
) -> Intent {
    Intent::new(
        IntentId::new(id).unwrap(),
        InstrumentId::from_decimal_str(
            "12345678900000000000000000000000000000000000000000000000000000000000000000001",
        )
        .unwrap(),
        side,
        Price::from_decimal_str(price).unwrap(),
        Qty::from_decimal_str(size).unwrap(),
        kind,
        UnixSeconds::new(seconds),
    )
    .unwrap()
}
pub(super) fn intent(id: u64, kind: OrderType, seconds: u64) -> Intent {
    economics(id, kind, seconds, Side::Buy, "0.55", "10")
}
#[allow(clippy::panic, reason = "Invalid fixture intents must fail the test.")]
pub(super) fn reservation(i: Intent) -> Reservation {
    let RiskDecision::Reserved(r) = reserve(&i) else {
        panic!("fixture reservation failed")
    };
    r
}
pub(super) fn fixture(i: Intent, body: Vec<u8>, hash: [u8; 32]) -> (Prepared, Reservation) {
    let r = reservation(i);
    (
        Prepared::from_intent(i, &r, body, hash, sha256(&bytes(SIG))).unwrap(),
        r,
    )
}
pub(super) fn prepared(id: u64) -> (Prepared, Reservation) {
    typed_prepared(id, OrderType::Fok, 0)
}
pub(super) fn typed_prepared(id: u64, kind: OrderType, seconds: u64) -> (Prepared, Reservation) {
    fixture(
        intent(id, kind, seconds),
        signed(kind, seconds),
        sha256(&id.to_be_bytes()),
    )
}
