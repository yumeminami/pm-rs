//! Job: Check stage intervals, distributions and engineering guards.
//! Why: Boundary errors can change the reported verdict.
//! Guarantees: Fixed integer samples reproduce every case.
//! Failure: Return the observed and expected values on disagreement.
//! Rejected: Clock-dependent samples.
//! Design: DESIGN.md section 14.7

use pm_loop::{error::LoopError, latency::*, latest::MonoNs};
use std::fmt::Debug;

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
        equal(Ok(series), quantiles(&values))?;
    }
    samples.reverse();
    equal(stage_report(&samples), Ok(report))?;
    equal(
        stage_report(&[missing, unordered]),
        Err(LoopError::Invalid("no complete samples")),
    )
}

#[test]
fn guards_at_the_boundary() -> Test {
    for (internal, total, backlog, internal_ok, tick_ok) in [
        (15_000_000, 40_000_000, false, true, true),
        (15_000_001, 40_000_000, true, false, true),
        (15_000_000, 40_000_001, false, true, false),
    ] {
        let mut s = stamps([0, 0, internal, internal, total]);
        s.behind_backlog = backlog;
        let report = stage_report(&[s]).map_err(|e| format!("{e:?}"))?;
        equal(
            guard_verdict(&report),
            GuardVerdict {
                tick_to_ack_ok: tick_ok,
                internal_ok,
                backlog_flagged: backlog,
            },
        )?;
    }
    Ok(())
}
