//! Model invariants independent of the original-Python numerical comparison.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
#![allow(clippy::disallowed_macros, reason = "Integration assertions")]
use pm_oms::strategy::{fair_value, shrink, Error, Point};
fn history() -> Vec<Point> {
    (0..61)
        .map(|i| Point {
            at_ms: 1_000_000 + i * 1000,
            price_micros: 100_000_000_000 + if i % 2 == 0 { 0 } else { 1_000_000 },
        })
        .collect()
}
#[test]
fn symmetric_probability_shrink_and_uniform_scaling_preserve_meaning() {
    let spot = history();
    let reference = [Point {
        at_ms: 1_000_000,
        price_micros: 100_000_000_000,
    }];
    let model = fair_value(&spot, &reference, 1000, 300, 1_060_000).unwrap();
    assert_eq!(model.probability_ppt, 500_000_000_000);
    assert!(model.sigma_ppt > 0);
    assert_eq!(
        shrink(model.probability_ppt, 5000, 6000, 750_000_000_000).unwrap(),
        537_500_000_000
    );
    let spot: Vec<_> = spot
        .iter()
        .map(|p| Point {
            at_ms: p.at_ms,
            price_micros: p.price_micros * 2,
        })
        .collect();
    let reference = [Point {
        at_ms: 1_000_000,
        price_micros: 200_000_000_000,
    }];
    assert_eq!(
        fair_value(&spot, &reference, 1000, 300, 1_060_000)
            .unwrap()
            .probability_ppt,
        model.probability_ppt
    );
}
#[test]
fn bounds_missing_history_future_points_and_unknown_shapes_fail_without_defaults() {
    let mut spot = history();
    let reference = [Point {
        at_ms: 1_000_000,
        price_micros: 100_000_000_000,
    }];
    assert_eq!(
        fair_value(&spot, &[], 1000, 300, 1_060_000),
        Err(Error::Reference)
    );
    assert_eq!(
        fair_value(&spot, &reference, 1000, 900, 1_060_000),
        Err(Error::Range)
    );
    spot.last_mut().unwrap().at_ms = 1_060_001;
    assert_eq!(
        fair_value(&spot, &reference, 1000, 300, 1_060_000),
        Err(Error::Spot)
    );
    let too_many = vec![reference[0]; 3601];
    assert_eq!(
        fair_value(&too_many, &reference, 1000, 300, 1_060_000),
        Err(Error::HistoryBound)
    );
    assert!(shrink(500_000_000_000, 6000, 5000, 750_000_000_000).is_err());
}
#[test]
fn tiny_returns_do_not_lose_digits_to_log_cancellation_or_price_multiplication() {
    let spot: Vec<_> = (0..61)
        .map(|i| Point {
            at_ms: 1_040_000 + i * 1000,
            price_micros: 9_000_000_000_000 + if i % 2 == 0 { 0 } else { 1 },
        })
        .collect();
    let reference = [Point {
        at_ms: 1_000_000,
        price_micros: 9_000_000_000_009,
    }];
    let model = fair_value(&spot, &reference, 1000, 300, 1_100_000).unwrap();
    // 60-digit Decimal: sigma=ln((P+1)/P), drift=0, variance factor=160.5.
    let expected = 238_727_028_091i64;
    assert!((model.probability_ppt - expected).checked_abs().unwrap() <= 100_000);
    // Reported ppt can round to zero; the internal model retains finer volatility.
    assert_eq!(model.sigma_ppt, 0);
}
