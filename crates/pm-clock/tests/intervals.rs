//! Interval containment under quantization, asymmetric delay and clock faults.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::disallowed_macros
)]
use pm_clock::*;

#[test]
fn quantization_and_arbitrary_delay_split_always_contain_actual_time() {
    for offset in [-2_000_000_000i128, 0, 2_000_000_000] {
        for fraction in [0, 1, 499_999_999, 999_999_998, 999_999_999] {
            for outgoing in [0, 1, 100_000_000, 500_000_000] {
                for returning in [0, 1, 100_000_000, 500_000_000] {
                    let sent = 10_000 * SECOND + fraction;
                    let received = sent + outgoing + returning;
                    let actual_at_server =
                        u64::try_from(i128::from(sent + outgoing) + offset).unwrap();
                    let sample = Sample {
                        sent_ns: sent,
                        received_ns: received,
                        elapsed_ns: outgoing + returning,
                        seconds: actual_at_server / SECOND,
                    };
                    for age in [0, 1, SECOND, MAX_AGE] {
                        let actual = u64::try_from(i128::from(received + age) + offset).unwrap();
                        let bounds = sample
                            .at(Point {
                                wall_ns: received + age,
                                elapsed_ns: age,
                            })
                            .unwrap();
                        assert!(
                            bounds.lower_ns <= actual && actual <= bounds.upper_ns,
                            "{sample:?} {age} {actual} {bounds:?}"
                        );
                    }
                }
            }
        }
    }
}
#[test]
fn invalid_samples_age_steps_and_overflow_fail_closed() {
    let sample = Sample {
        sent_ns: 10_000 * SECOND,
        received_ns: 10_000 * SECOND + 100_000_000,
        elapsed_ns: 100_000_000,
        seconds: 10_000,
    };
    let point = Point {
        wall_ns: sample.received_ns,
        elapsed_ns: 0,
    };
    assert!(sample.at(point).is_ok());
    assert_eq!(
        sample.at(Point {
            wall_ns: point.wall_ns + MAX_AGE + 1,
            elapsed_ns: MAX_AGE + 1
        }),
        Err(Fault::Stale)
    );
    assert_eq!(
        sample.at(Point {
            wall_ns: point.wall_ns - 1,
            elapsed_ns: 0
        }),
        Err(Fault::ClockStep)
    );
    assert_eq!(
        sample.at(Point {
            wall_ns: point.wall_ns + PAIR_UNCERTAINTY + 1,
            elapsed_ns: 0
        }),
        Err(Fault::ClockStep)
    );
    assert_eq!(
        sample.at(Point {
            wall_ns: point.wall_ns,
            elapsed_ns: PAIR_UNCERTAINTY + 1
        }),
        Err(Fault::ClockStep)
    );
    let mut bad = sample;
    bad.received_ns = sample.sent_ns - 1;
    assert_eq!(bad.at(point), Err(Fault::ClockStep));
    let mut bad = sample;
    bad.seconds = u64::MAX;
    assert_eq!(bad.at(point), Err(Fault::Overflow));
    let mut bad = sample;
    bad.seconds += 10;
    assert_eq!(bad.at(point), Err(Fault::Skew));
    let mut bad = sample;
    bad.elapsed_ns = MAX_RTT + 1;
    bad.received_ns = bad.sent_ns + bad.elapsed_ns;
    assert_eq!(
        bad.at(Point {
            wall_ns: bad.received_ns,
            elapsed_ns: 0
        }),
        Err(Fault::Slow)
    );
}
#[test]
fn deadline_uses_upper_bound_and_uncertainty_including_boundary() {
    let b = Bounds {
        lower_ns: 10 * SECOND,
        upper_ns: 11 * SECOND,
    };
    assert_eq!(b.permit_before(17 * SECOND, 5 * SECOND), Ok(()));
    assert_eq!(
        b.permit_before(17 * SECOND - 1, 5 * SECOND),
        Err(Fault::Deadline)
    );
    assert_eq!(b.permit_before(SECOND, 5 * SECOND), Err(Fault::Deadline));
    assert_eq!(b.midpoint_seconds(), Ok(10));
    assert_eq!(b.offsets(12 * SECOND), Ok((-2_000_000_000, -1_000_000_000)));
    assert!(Bounds {
        lower_ns: u64::MAX,
        upper_ns: 0
    }
    .midpoint_seconds()
    .is_err());
}
