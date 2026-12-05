//! Independent policy boundaries, explicit time uncertainty and local rejections.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::disallowed_macros
)]
use pm_clock::{Bounds, Point, Sample, SECOND};
use pm_oms::*;
use pm_types::*;
fn market() -> MarketMeta {
    MarketMeta {
        instrument: InstrumentId::from_decimal_str("1234").unwrap(),
        tick: Price::new(10),
        minimum: Qty::from_decimal_str("5").unwrap(),
        start_ns: 900 * SECOND,
        end_ns: 1200 * SECOND,
        closed_at_ns: None,
        active: true,
        accepting: true,
        order_book: true,
        closed: false,
    }
}
fn order(kind: OrderType) -> Intent {
    Intent::new(
        IntentId::new(1).unwrap(),
        market().instrument,
        Side::Buy,
        Price::new(4310),
        Qty::from_decimal_str("5").unwrap(),
        kind,
        UnixSeconds::new(if kind == OrderType::Gtd { 1260 } else { 0 }),
    )
    .unwrap()
}
#[test]
fn send_deadlines_use_upper_bound_and_full_width_for_every_order_kind() {
    for (kind, limit) in [
        (OrderType::Gtd, 1074),
        (OrderType::Gtc, 1194),
        (OrderType::Fak, 1194),
        (OrderType::Fok, 1194),
    ] {
        let bounds = Bounds {
            lower_ns: (limit - 1) * SECOND,
            upper_ns: limit * SECOND,
        };
        assert_eq!(check_market(order(kind), market(), bounds), Ok(()));
        assert_eq!(
            check_market(
                order(kind),
                market(),
                Bounds {
                    lower_ns: bounds.lower_ns + 1,
                    upper_ns: bounds.upper_ns + 1
                }
            ),
            Err(MarketRejection::Deadline)
        );
    }
    assert_eq!(
        check_market(
            order(OrderType::Fak),
            market(),
            Bounds {
                lower_ns: 900 * SECOND - 1,
                upper_ns: 901 * SECOND
            }
        ),
        Err(MarketRejection::NotStarted)
    );
}
#[test]
fn market_flags_ticks_quantities_identity_and_expiration_are_binding() {
    let bounds = Bounds {
        lower_ns: 1000 * SECOND,
        upper_ns: 1001 * SECOND,
    };
    for flag in 0..5 {
        let mut market = market();
        match flag {
            0 => market.active = false,
            1 => market.accepting = false,
            2 => market.order_book = false,
            3 => market.closed = true,
            _ => market.closed_at_ns = Some(1000 * SECOND),
        }
        assert_eq!(
            check_market(order(OrderType::Gtd), market, bounds),
            Err(MarketRejection::Closed)
        );
    }
    let m = market();
    let check = |instrument, price, size, expiry| {
        check_market_terms(
            m,
            instrument,
            price,
            size,
            OrderType::Gtd,
            UnixSeconds::new(expiry),
            bounds,
        )
    };
    assert_eq!(
        check(m.instrument, Price::new(4311), m.minimum, 1260),
        Err(MarketRejection::Tick)
    );
    assert_eq!(
        check(
            m.instrument,
            Price::new(4310),
            Qty::new(4_990_000).unwrap(),
            1260
        ),
        Err(MarketRejection::Size)
    );
    assert_eq!(
        check(m.instrument, Price::new(4310), m.minimum, 1261),
        Err(MarketRejection::Expiration)
    );
    assert_eq!(
        check(
            InstrumentId::from_decimal_str("4321").unwrap(),
            Price::new(4310),
            m.minimum,
            1260
        ),
        Err(MarketRejection::Instrument)
    );
}
#[test]
fn fast_and_slow_host_clocks_cannot_send_past_the_real_deadline() {
    for offset in [-2i64, 0, 2] {
        for actual_seconds in 1194..=1202u64 {
            let local =
                u64::try_from(i64::try_from(actual_seconds).unwrap() - offset).unwrap() * SECOND;
            let sample = Sample {
                sent_ns: local,
                received_ns: local + 100_000_000,
                elapsed_ns: 100_000_000,
                seconds: actual_seconds,
            };
            let bounds = sample
                .at(Point {
                    wall_ns: sample.received_ns,
                    elapsed_ns: 0,
                })
                .unwrap();
            assert!(check_market(order(OrderType::Fak), market(), bounds).is_err());
        }
    }
}
