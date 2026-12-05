//! Verify fixed-point math against independent rounded reference values.
//! Fail on precision drift or invalid domain acceptance. Rejected: tolerance
//! for cash rounding.
#![allow(clippy::disallowed_macros)]
use pm_strategy::{fee, fixed};

#[test]
fn exact_fees_for_btc_and_eth() {
    for (rate, expected) in [
        (50_000, [22_500, 62_500, 22_500]),
        (10_000, [4500, 12_500, 4500]),
    ] {
        for (pips, micros) in [1000, 5000, 9000].into_iter().zip(expected) {
            assert_eq!(fee::fee(5_000_000, rate, pips), Some(micros));
        }
    }
    assert_eq!(fee::fee(1, 10_000, 5000), Some(1));
    assert_eq!(fee::cost(1, 5000), Some(1));
}

#[test]
fn integer_root_at_boundaries() {
    for (n, root) in [
        (0, 0),
        (1, 1),
        (2, 1),
        (15, 3),
        (16, 4),
        (17, 4),
        (u128::MAX, u128::from(u64::MAX)),
    ] {
        assert_eq!(fixed::isqrt(n), root);
    }
}

#[test]
fn logarithm_within_one_ppb() {
    for (n, d, expected) in [
        (10_001, 10_000, 99_995),
        (1049, 1000, 47_837_329),
        (951, 1000, -50_241_216),
        (1000, 1000, 0),
    ] {
        assert_eq!(fixed::ln_ratio(n, d), Some(expected));
    }
    assert_eq!(fixed::ln_ratio(1050, 1000), None);
    assert_eq!(fixed::ln_ratio(950, 1000), None);
    assert_eq!(fixed::ln_ratio(1, 0), None);
}

#[test]
fn normal_cdf_reference_points() {
    for (z, expected) in [
        (0, 500_000),
        (1_000_000, 841_345),
        (1_960_000, 975_002),
        (-1_000_000, 158_655),
    ] {
        assert!(fixed::phi(z).abs_diff(expected) <= 2);
    }
    assert_eq!(fixed::phi(i64::MAX), fixed::phi(4_000_000));
    assert_eq!(fixed::phi(i64::MIN), fixed::phi(-4_000_000));
    assert_eq!(fixed::phi(5000), 501_995);
}

#[test]
fn exponential_ppb_matches_rounded_reference() {
    for (input, output) in [
        (0, 1_000_000_000),
        (1_000_000, 1_001_000_500),
        (-1_000_000, 999_000_500),
        (50_000_000, 1_051_271_096),
        (-50_000_000, 951_229_425),
    ] {
        assert_eq!(fixed::exp_ppb(input), Some(output));
    }
    assert_eq!(fixed::exp_ppb(50_000_001), None);
}
