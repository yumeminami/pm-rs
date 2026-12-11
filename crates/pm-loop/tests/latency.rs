//! Job: Check stage intervals, distributions and engineering guards.
//! Why: Boundary errors can change the reported verdict.
//! Guarantees: Fixed integer samples reproduce every case.
//! Failure: Return the observed and expected values on disagreement.
//! Rejected: Clock-dependent samples.
//! Design: DESIGN.md section 14.7

use pm_loop::{error::LoopError, latency::*, latest::MonoNs};
use std::fmt::Debug;
use GuardStatus::{Fail, Inconclusive, Pass};

type Test = Result<(), String>;
fn equal<T: PartialEq + Debug>(actual: T, expected: T) -> Test {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("got {actual:?}, expected {expected:?}"))
    }
}
fn stamps([a, b, c, d, e]: [u64; 5]) -> StageStamps {
    StageStamps {
        t1_received: MonoNs(a),
        t2_computed: Some(MonoNs(b)),
        t3_signed: Some(MonoNs(c)),
        t3c_committed: Some(MonoNs(d)),
        t4_replied: Some(MonoNs(e)),
        behind_backlog: false,
    }
}

#[test]
fn golden_stage_deltas() -> Test {
    for (times, expected) in [
        (
            [1000, 1500, 1900, 4900, 9900],
            [500, 400, 3000, 5000, 8900, 900, 8000],
        ),
        ([u64::MAX; 5], [0; 7]),
    ] {
        let d = stage_deltas(&stamps(times)).map_err(|e| format!("{e:?}"))?;
        equal(
            [
                d.compute_ns,
                d.sign_ns,
                d.commit_ns,
                d.send_ns,
                d.tick_to_ack_ns,
                d.t3_minus_t1_ns,
                d.t4_minus_t3_ns,
            ],
            expected,
        )?;
    }
    Ok(())
}

#[test]
fn missing_and_out_of_order() -> Test {
    let base = stamps([1, 2, 3, 4, 5]);
    for sample in [
        StageStamps {
            t2_computed: None,
            ..base
        },
        StageStamps {
            t3_signed: None,
            ..base
        },
        StageStamps {
            t3c_committed: None,
            ..base
        },
        StageStamps {
            t4_replied: None,
            ..base
        },
    ] {
        let before = sample;
        equal(
            stage_deltas(&sample),
            Err(LoopError::Invalid("stage stamp missing")),
        )?;
        equal(sample, before)?;
    }
    for times in [
        [1, 2, 3, 2, 5],
        [1, 0, 3, 4, 5],
        [1, 2, 3, 4, 3],
        [1, 2, 1, 4, 5],
    ] {
        let sample = stamps(times);
        let before = sample;
        equal(
            stage_deltas(&sample),
            Err(LoopError::Invalid("stage stamps out of order")),
        )?;
        equal(sample, before)?;
    }
    Ok(())
}

#[test]
fn nearest_rank_golden() -> Test {
    let shuffled: Vec<_> = (41..=80).chain(1..=40).chain((81..=100).rev()).collect();
    for (mut input, [count, p50_ns, p95_ns, p99_ns, max_ns]) in [
        (shuffled, [100, 50, 95, 99, 100]),
        (vec![17], [1, 17, 17, 17, 17]),
        ((1..=10).collect(), [10, 5, 10, 10, 10]),
        ((1..=20).collect(), [20, 10, 19, 20, 20]),
        (vec![2, 8, 2, 8, 2], [5, 2, 8, 8, 8]),
    ] {
        let expected = Ok(Quantiles {
            count,
            p50_ns,
            p95_ns,
            p99_ns,
            max_ns,
        });
        equal(quantiles(&input), expected)?;
        input.reverse();
        equal(quantiles(&input), expected)?;
    }
    equal(quantiles(&[]), Err(LoopError::Invalid("no samples")))
}

#[test]
fn report_counts_and_determinism() -> Test {
    let a = stamps([1, 2, 5, 9, 12]);
    let b = StageStamps {
        behind_backlog: true,
        ..stamps([0, 1, 1, 1, 9])
    };
    let missing = StageStamps {
        t3_signed: None,
        ..b
    };
    let unordered = StageStamps {
        t3_signed: Some(MonoNs(10)),
        ..b
    };
    let mut samples = [a, b, missing, b, unordered];
    let report = stage_report(&samples).map_err(|e| format!("{e:?}"))?;
    equal(
        (
            report.samples,
            report.rejected_missing,
            report.rejected_out_of_order,
            report.behind_backlog,
        ),
        (3, 1, 1, 2),
    )?;
    equal(report.label, BOX_TO_VENUE_LABEL)?;
    for (series, values) in [
        (report.compute, [1, 1, 1]),
        (report.sign, [3, 0, 0]),
        (report.commit, [4, 0, 0]),
        (report.send, [3, 8, 8]),
        (report.tick_to_ack, [11, 9, 9]),
        (report.t3_minus_t1, [4, 1, 1]),
        (report.t4_minus_t3, [7, 8, 8]),
    ] {
        equal(Ok(series), quantiles(&values).map(Some))?;
    }
    samples.reverse();
    equal(stage_report(&samples), Ok(report))?;
    let rejected = report_for(&[missing, unordered])?;
    equal(
        (
            rejected.samples,
            rejected.rejected_missing,
            rejected.rejected_out_of_order,
        ),
        (0, 1, 1),
    )
}

fn report_for(samples: &[StageStamps]) -> Result<StageReport, String> {
    stage_report(samples).map_err(|e| format!("{e:?}"))
}

fn strict(min: u64) -> Result<GuardPolicy, String> {
    GuardPolicy::strict(min).map_err(|e| format!("{e:?}"))
}

fn check(report: &StageReport, policy: &GuardPolicy, expected: [GuardStatus; 3]) -> Test {
    let v = guard_verdict(report, policy);
    equal([v.tick_to_ack, v.internal, v.overall], expected)
}

fn missing_reply() -> StageStamps {
    StageStamps {
        t4_replied: None,
        ..stamps([0; 5])
    }
}

#[test]
fn guards_at_the_boundary() -> Test {
    let policy = strict(20)?;
    for (internal, total, backlog, expected) in [
        (15_000_000, 40_000_000, false, [Pass, Pass, Pass]),
        (15_000_001, 40_000_000, true, [Pass, Fail, Fail]),
        (15_000_000, 40_000_001, false, [Fail, Pass, Fail]),
    ] {
        let mut s = stamps([0, 0, internal, internal, total]);
        s.behind_backlog = backlog;
        let r = report_for(&[s; 20])?;
        check(&r, &policy, expected)?;
        equal(guard_verdict(&r, &policy).backlog_flagged, backlog)?;
    }
    Ok(())
}

#[test]
fn insufficient_samples_cannot_pass() -> Test {
    let fast = stamps([0; 5]);
    let slow = stamps([0, 0, 16_000_000, 16_000_000, 41_000_000]);
    for r in [
        report_for(&[fast])?,
        report_for(&[fast; 19])?,
        report_for(&[slow])?,
    ] {
        check(&r, &strict(20)?, [Inconclusive; 3])?;
    }
    Ok(())
}

#[test]
fn missing_or_out_of_order_cannot_pass() -> Test {
    let tolerant = GuardPolicy::new(20, 1, 1).map_err(|e| format!("{e:?}"))?;
    for rejected in [missing_reply(), stamps([0, 2, 1, 3, 4])] {
        let mut rows = vec![stamps([0; 5]); 20];
        rows.push(rejected);
        let r = report_for(&rows)?;
        check(&r, &strict(20)?, [Inconclusive; 3])?;
        check(&r, &tolerant, [Pass; 3])?;
    }
    Ok(())
}

#[test]
fn survivorship_case() -> Test {
    let mut rows = vec![missing_reply(); 10_000];
    rows.extend([stamps([0, 2, 1, 3, 4]); 500]);
    rows.push(stamps([0; 5]));
    let r = report_for(&rows)?;
    equal(
        (r.samples, r.rejected_missing, r.rejected_out_of_order),
        (1, 10_000, 500),
    )?;
    check(&r, &strict(1)?, [Inconclusive; 3])
}

#[test]
fn all_rejected_is_inconclusive() -> Test {
    let r = report_for(&[missing_reply(), stamps([0, 2, 1, 3, 4])])?;
    equal(
        (r.samples, r.rejected_missing, r.rejected_out_of_order),
        (0, 1, 1),
    )?;
    equal(
        [
            r.compute,
            r.sign,
            r.commit,
            r.send,
            r.tick_to_ack,
            r.t3_minus_t1,
            r.t4_minus_t3,
        ],
        [None; 7],
    )?;
    check(&r, &strict(1)?, [Inconclusive; 3])
}

#[test]
fn demonstrated_breach_with_rejections_is_fail() -> Test {
    let mut rows = vec![stamps([0, 0, 0, 0, 40_000_001]); 20];
    rows.push(missing_reply());
    check(
        &report_for(&rows)?,
        &strict(20)?,
        [Fail, Inconclusive, Fail],
    )
}

#[test]
fn policy_rejects_zero_min_samples() -> Test {
    let error = Err(LoopError::Invalid("min_samples must be positive"));
    equal(GuardPolicy::new(0, 1, 1), error)?;
    equal(GuardPolicy::strict(0), error)
}
