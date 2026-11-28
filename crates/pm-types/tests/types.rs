//! Exercise public constructors and conversions as downstream callers use them.
//! Exact units and canonical output survive a round trip. Invalid values return
//! typed errors. Private-field fixtures would bypass the construction rules.
#![allow(
    clippy::disallowed_macros,
    reason = "Integration tests use assertions."
)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use pm_types::*;
use TypesError::*;

#[test]
fn price_qty_decimal_round_trip() {
    let mut buf = [0; 20];
    macro_rules! round_trip {
        ($ty:ty, $input:expr, $canonical:expr) => {{
            let value = <$ty>::from_decimal_str($input).unwrap();
            let out = value.write_decimal(&mut buf).unwrap();
            assert_eq!(out, $canonical);
            assert_eq!(<$ty>::from_decimal_str(out), Ok(value));
        }};
    }
    round_trip!(Price, "000.440000", "0.44");
    round_trip!(Price, "0.39", "0.39");
    round_trip!(Price, "0.0001", "0.0001");
    round_trip!(Price, "0.9999", "0.9999");
    round_trip!(Qty, "005.000000000", "5");
    round_trip!(Qty, "9223372036854.775807", "9223372036854.775807");
    let mut short = [b'x'; 2];
    assert_eq!(
        Price::new(4400).write_decimal(&mut short),
        Err(BufferTooSmall)
    );
    assert_eq!(short, [b'x'; 2]);
}

#[test]
fn price_qty_reject_invalid_decimal() {
    for input in ["", ".", ".4", "+1", "-1", "0.44.1", " 1", "1 ", "1e2", "１"] {
        assert_eq!(Price::from_decimal_str(input), Err(Format));
        assert_eq!(Qty::from_decimal_str(input), Err(Format));
    }
    for input in ["0", "000.", "1", "1.0", "1.0000", "10", "429496.7295"] {
        assert_eq!(Price::from_decimal_str(input), Err(OutOfRange));
    }
    assert_eq!(Price::from_decimal_str("1.00001"), Err(Precision));
    assert_eq!(Qty::from_decimal_str("1.0000001"), Err(Precision));
    assert_eq!(Price::from_decimal_str("429496.7296"), Err(Overflow));
    assert_eq!(Qty::from_decimal_str("9223372036854.775808"), Err(Overflow));
}

#[test]
fn notional_demo_values_exact() {
    let five = Qty::from_decimal_str("5").unwrap();
    for (input, cash) in [("0.44", 2_200_000), ("0.39", 1_950_000)] {
        assert_eq!(
            notional(Price::from_decimal_str(input).unwrap(), five),
            Ok(Micros::new(cash))
        );
    }
}

#[test]
fn notional_checks_range_and_precision() {
    assert_eq!(
        notional(Price::new(1), Qty::new(1).unwrap()),
        Err(Precision)
    );
    assert_eq!(
        notional(Price::new(1), Qty::new(1000).unwrap()),
        Err(Precision)
    );
    assert_eq!(
        notional(Price::new(9999), Qty::new(i64::MAX).unwrap()),
        Err(Precision)
    );
    let qty_units = i64::MAX / 10_000;
    let qty = Qty::new(qty_units * 10_000).unwrap();
    assert_eq!(
        notional(Price::new(9999), qty),
        Ok(Micros::new(qty_units * 9999))
    );
    for pips in [0, 10_000, u32::MAX] {
        assert_eq!(notional(Price::new(pips), qty), Err(OutOfRange));
    }
}

#[test]
fn intent_new_rejects_zero_and_bad_expiration() {
    let id = IntentId::new(1).unwrap();
    let instrument = InstrumentId::from_decimal_str("256").unwrap();
    let size = Qty::new(5_000_000).unwrap();
    let price = Price::new(4400);
    let make = |price, kind, seconds| {
        Intent::new(
            id,
            instrument,
            Side::Buy,
            price,
            size,
            kind,
            UnixSeconds::new(seconds),
        )
    };
    assert_eq!(Qty::new(0), Err(Zero));
    assert_eq!(Qty::new(-1), Err(Zero));
    for pips in [0, 10_000, u32::MAX] {
        assert_eq!(make(Price::new(pips), OrderType::Gtd, 1), Err(OutOfRange));
    }
    for pips in [1, 9999] {
        assert!(make(Price::new(pips), OrderType::Gtd, 1).is_ok());
    }
    assert_eq!(make(price, OrderType::Gtd, 0), Err(BadExpiration));
    for kind in [OrderType::Fok, OrderType::Fak] {
        assert_eq!(make(price, kind, 1), Err(BadExpiration));
        assert!(make(price, kind, 0).is_ok());
    }
    let intent = make(price, OrderType::Gtd, 1).unwrap();
    assert_eq!(intent.id(), id);
    assert_eq!(intent.instrument(), instrument);
    assert_eq!(intent.side(), Side::Buy);
    assert_eq!(intent.price(), price);
    assert_eq!(intent.signed_shares(), size);
    assert_eq!(intent.order_type(), OrderType::Gtd);
    assert_eq!(intent.expiration().seconds(), 1);
}

#[test]
fn instrument_id_decimal_round_trip() {
    let mut buf = [0; 78];
    let id = InstrumentId::from_decimal_str("00256").unwrap();
    let mut bytes = [0; 32];
    bytes[30] = 1;
    assert_eq!(id.bytes(), bytes);
    assert_eq!(id.write_decimal(&mut buf), Ok("256"));
    let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
    let over = "115792089237316195423570985008687907853269984665640564039457584007913129639936";
    let largest = InstrumentId::new([255; 32]).unwrap();
    assert_eq!(InstrumentId::from_decimal_str(max), Ok(largest));
    assert_eq!(largest.write_decimal(&mut buf), Ok(max));
    assert_eq!(InstrumentId::from_decimal_str(over), Err(Overflow));
    assert_eq!(InstrumentId::from_decimal_str("0"), Err(Zero));
    assert_eq!(InstrumentId::new([0; 32]), Err(Zero));
}

#[test]
fn order_key_and_ids_reject_zero() {
    assert_eq!(RunId::new(0), Err(Zero));
    assert_eq!(IntentId::new(0), Err(Zero));
    let run = RunId::new(1).unwrap();
    let id = IntentId::new(2).unwrap();
    assert_eq!(RunId::new(run.get()), Ok(run));
    assert_eq!(IntentId::new(id.get()), Ok(id));
    assert_eq!(OrderKey::new(run, 0), Err(Zero));
    let key = OrderKey::new(run, 3).unwrap();
    assert_eq!(key.run(), run);
    assert_eq!(key.local_counter(), 3);
    assert_eq!(OrderKey::new(run, 3), Ok(key));
}

#[test]
fn pre_sign_price_must_match_market_tick() {
    for (price, tick, result) in [
        (5550, 100, Err(TypesError::Precision)),
        (5500, 100, Ok(())),
        (1230, 10, Ok(())),
        (5500, 0, Err(TypesError::OutOfRange)),
        (5500, 10000, Err(TypesError::OutOfRange)),
    ] {
        assert_eq!(
            pm_types::price_on_market_tick(Price::new(price), Price::new(tick)),
            result
        );
    }
}
