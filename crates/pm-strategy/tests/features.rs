//! Verify market-derived features and kill-state transitions directly from
//! replay inputs. Rejected: deriving freshness from the simulation clock.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod support;
use pm_strategy::*;
use support::*;

#[test]
fn composite_median_dispersion_and_two_second_age_limit() {
    let mut p = Pack::new(Vec::new()).unwrap();
    venue(&mut p, 0, Asset::Btc, Venue::Coinbase, 100_000_000);
    assert_eq!(p.market().composite(Asset::Btc), None);
    venue(&mut p, 0, Asset::Btc, Venue::Hyperliquid, 100_020_000);
    assert_eq!(p.market().latest_spot(Asset::Btc), Some(100_010_000));
    venue(&mut p, 0, Asset::Btc, Venue::Binance, 100_010_000);
    let result = p.market().composite(Asset::Btc).unwrap();
    assert_eq!(result.price_micros, 100_010_000);
    assert_eq!(result.dispersion_bp_ppm, 1_999_800);
    tick(&mut p, 2000);
    assert!(p.market().composite(Asset::Btc).is_some());
    tick(&mut p, 2001);
    assert!(p.market().composite(Asset::Btc).is_none());
    assert_eq!(p.market().spot_at(Asset::Btc, 1), Some(100_010_000));
}

#[test]
fn spot_pause_latches_only_after_five_seconds_and_recovers_after_sixty_healthy() {
    let mut p = Pack::new(Vec::new()).unwrap();
    spot(&mut p, 0, Asset::Btc, 100_000_000);
    tick(&mut p, 7001);
    assert!(!p.market().spot_paused(Asset::Btc));
    tick(&mut p, 7002);
    assert!(p.market().spot_paused(Asset::Btc));
    for second in 8..=67 {
        spot(&mut p, second, Asset::Btc, 100_000_000);
    }
    assert!(p.market().spot_paused(Asset::Btc));
    spot(&mut p, 68, Asset::Btc, 100_000_000);
    assert!(!p.market().spot_paused(Asset::Btc));

    // Even when no events arrive during the outage, recovery must be delayed.
    spot(&mut p, 90, Asset::Btc, 100_000_000);
    assert!(p.market().spot_paused(Asset::Btc));
}

#[test]
fn sig1_uses_centered_population_variance_and_bounds_history() {
    let mut p = Pack::new(Vec::new()).unwrap();
    for s in 0..=3800 {
        let price = if s % 2 == 0 { 100_000_000 } else { 100_010_000 };
        spot(&mut p, s, Asset::Btc, price);
        tick(&mut p, s * 1000);
        if s == 899 {
            assert_eq!(p.market().sigma_ppb(Asset::Btc), None);
        }
        if s == 900 {
            assert_eq!(p.market().sigma_ppb(Asset::Btc), Some(99_995));
        }
    }
    assert_eq!(p.market().sigma_ppb(Asset::Btc), Some(99_995));
    assert_eq!(p.market().spot_at(Asset::Btc, 2000), Some(100_000_000));
    assert_eq!(p.market().spot_at(Asset::Btc, 200), None);
}

#[test]
fn twap_uses_sixty_observations_at_expiry_and_gamma_records_basis() {
    let mut p = Pack::new(Vec::new()).unwrap();
    let w = WindowId { t0_s: 1000, ..W };
    for second in 0..=1300 {
        spot(
            &mut p,
            second,
            Asset::Btc,
            if second.is_multiple_of(2) {
                100_000_000
            } else {
                100_002_000
            },
        );
        if second == 1000 {
            open(&mut p, 1_000_000, w, UP, DOWN);
        }
        if second == 1100 {
            strike(&mut p, 1_100_000, w, 100_000_999, StrikeSource::Gamma);
        }
        tick(&mut p, second * 1000);
    }
    let window = p.market().window(w).unwrap();
    let k = p.market().strike(window).unwrap();
    assert_eq!(k.khat_micros, Some(100_001_000));
    assert_eq!(k.known_at_ms, Some(1_100_000));
    assert_eq!(k.basis_bp_ppm, Some(99));
    assert_eq!(
        p.market().fv(window, 1300, 90_000_000, true),
        Some(1_000_000)
    );
    assert_eq!(p.market().fv(window, 1290, 99_900_000, true), Some(32));
    assert!(p.market().fv(window, 1290, 100_002_000, true).unwrap() > 500_000);
}

#[test]
fn midpoint_checks_both_sides_spread_and_rest_age() {
    let mut p = Pack::new(Vec::new()).unwrap();
    open(&mut p, 0, W, UP, DOWN);
    book(&mut p, 0, UP, &[(4500, 10)], &[(5500, 10)]);
    assert_eq!(p.market().mid(UP), Some(500_000));
    tick(&mut p, 3001);
    assert_eq!(p.market().mid(UP), None);
    p.apply(Event::BookVerified {
        token: UP,
        at_ms: 3001,
    });
    tick(&mut p, 18_001);
    assert_eq!(p.market().mid(UP), Some(500_000));
    tick(&mut p, 18_002);
    assert_eq!(p.market().mid(UP), None);
    book(&mut p, 18_003, UP, &[(4499, 10)], &[(5500, 10)]);
    assert_eq!(p.market().mid(UP), None);
    book(&mut p, 18_004, UP, &[(5000, 10)], &[]);
    assert_eq!(p.market().mid(UP), None);
}

#[test]
fn clock_skew_latches_data_pause_above_two_seconds() {
    let mut p = Pack::new(Vec::new()).unwrap();
    p.apply(Event::ClockSkew {
        at_ms: 1,
        abs_skew_ms: 2001,
    });
    assert!(p.market().clock_paused());
    p.apply(Event::ClockSkew {
        at_ms: 2,
        abs_skew_ms: 2000,
    });
    assert!(!p.market().clock_paused());
}
