//! Job: Measure elapsed time from receipt through venue reply.
//! Why: A serial single in-flight request can hide where time was spent.
//! Guarantees: Every interval uses caller-supplied monotonic nanoseconds.
//! With at least the policy minimum of complete samples, a p95 above its limit
//! (40,000,000 ns tick-to-ack or 15,000,000 ns internal) fails even with rejections.
//! Otherwise, too few samples or either rejection count above policy is inconclusive.
//! Otherwise the guard passes, including equality. Overall, fail takes precedence
//! over inconclusive, then pass. Any complete backlog sample flags the report.
//! Failure: With no complete samples, retain rejection counts and omit all quantiles.
//! Rejected: Attributing the entire response interval to computation.
//! Design: DESIGN.md section 14.7

use crate::error::{LoopError, Result};
use crate::latest::MonoNs;
use alloc::vec::Vec;
/// Label for measurements taken on the test path.
pub const BOX_TO_VENUE_LABEL: &str = "box-to-venue, not production";
/// Observed timestamps for one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageStamps {
    /// T3c waited behind the journal backlog. Interpret latency guards with this flag.
    pub behind_backlog: bool,
    /// Input received.
    pub t1_received: MonoNs,
    /// Computation finished.
    pub t2_computed: Option<MonoNs>,
    /// Signing finished.
    pub t3_signed: Option<MonoNs>,
    /// Journal commit finished.
    pub t3c_committed: Option<MonoNs>,
    /// Venue reply received.
    pub t4_replied: Option<MonoNs>,
}
/// Stage intervals in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageDeltas {
    /// Receipt to computation.
    pub compute_ns: u64,
    /// Computation to signing.
    pub sign_ns: u64,
    /// Signing to commit.
    pub commit_ns: u64,
    /// Commit to reply.
    pub send_ns: u64,
    /// Receipt to reply.
    pub tick_to_ack_ns: u64,
    /// Receipt to signing (T3 - T1).
    pub t3_minus_t1_ns: u64,
    /// Signing to reply (T4 - T3).
    pub t4_minus_t3_ns: u64,
}
const MISSING: LoopError = LoopError::Invalid("stage stamp missing");
const UNORDERED: LoopError = LoopError::Invalid("stage stamps out of order");

/// Measure one process run. Never mix in a bare MonoNs from another epoch.
pub fn stage_deltas(stamps: &StageStamps) -> Result<StageDeltas> {
    let t1 = stamps.t1_received.0;
    let t2 = stamps.t2_computed.ok_or(MISSING)?.0;
    let t3 = stamps.t3_signed.ok_or(MISSING)?.0;
    let t3c = stamps.t3c_committed.ok_or(MISSING)?.0;
    let t4 = stamps.t4_replied.ok_or(MISSING)?.0;
    let delta = |end: u64, start| end.checked_sub(start).ok_or(UNORDERED);
    Ok(StageDeltas {
        compute_ns: delta(t2, t1)?,
        sign_ns: delta(t3, t2)?,
        commit_ns: delta(t3c, t3)?,
        send_ns: delta(t4, t3c)?,
        tick_to_ack_ns: delta(t4, t1)?,
        t3_minus_t1_ns: delta(t3, t1)?,
        t4_minus_t3_ns: delta(t4, t3)?,
    })
}
/// Nearest-rank latency summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quantiles {
    /// Number of samples.
    pub count: u64,
    /// Median in nanoseconds.
    pub p50_ns: u64,
    /// 95th percentile in nanoseconds.
    pub p95_ns: u64,
    /// 99th percentile in nanoseconds.
    pub p99_ns: u64,
    /// Largest sample in nanoseconds.
    pub max_ns: u64,
}
/// Summarize samples by nearest rank, without interpolation.
pub fn quantiles(samples: &[u64]) -> Result<Quantiles> {
    summarize(samples.to_vec())
}

fn summarize(mut sorted: Vec<u64>) -> Result<Quantiles> {
    sorted.sort_unstable();
    let max_ns = *sorted.last().ok_or(LoopError::Invalid("no samples"))?;
    let count = u64::try_from(sorted.len()).map_err(|_| LoopError::Overflow)?;
    let percentile = |p: u128| {
        let index = p
            .checked_mul(u128::from(count))?
            .checked_add(99)?
            .checked_div(100)?
            .checked_sub(1)?;
        sorted.get(usize::try_from(index).ok()?).copied()
    };
    Ok(Quantiles {
        count,
        p50_ns: percentile(50).ok_or(LoopError::Overflow)?,
        p95_ns: percentile(95).ok_or(LoopError::Overflow)?,
        p99_ns: percentile(99).ok_or(LoopError::Overflow)?,
        max_ns,
    })
}

/// Stage distributions and sample accounting for the test path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageReport {
    /// Measurement path (BOX_TO_VENUE_LABEL).
    pub label: &'static str,
    /// Complete ordered samples.
    pub samples: u64,
    /// Samples missing a stamp.
    pub rejected_missing: u64,
    /// Complete samples with reversed stamps.
    pub rejected_out_of_order: u64,
    /// Valid samples delayed by the journal backlog.
    pub behind_backlog: u64,
    /// Receipt to computation distribution.
    pub compute: Option<Quantiles>,
    /// Computation to signing distribution.
    pub sign: Option<Quantiles>,
    /// Signing to commit distribution.
    pub commit: Option<Quantiles>,
    /// Commit to reply distribution.
    pub send: Option<Quantiles>,
    /// Receipt to reply distribution.
    pub tick_to_ack: Option<Quantiles>,
    /// Receipt to signing distribution.
    pub t3_minus_t1: Option<Quantiles>,
    /// Signing to reply distribution.
    pub t4_minus_t3: Option<Quantiles>,
}

/// Summarize complete samples and count each rejection by cause.
pub fn stage_report(stamps: &[StageStamps]) -> Result<StageReport> {
    let mut columns = [const { Vec::new() }; 7];
    let (mut rejected_missing, mut rejected_out_of_order, mut behind_backlog) = (0u64, 0u64, 0u64);
    for stamps in stamps {
        let counter = match stage_deltas(stamps) {
            Ok(d) => {
                for (column, value) in columns.iter_mut().zip([
                    d.compute_ns,
                    d.sign_ns,
                    d.commit_ns,
                    d.send_ns,
                    d.tick_to_ack_ns,
                    d.t3_minus_t1_ns,
                    d.t4_minus_t3_ns,
                ]) {
                    column.push(value);
                }
                if !stamps.behind_backlog {
                    continue;
                }
                &mut behind_backlog
            }
            Err(MISSING) => &mut rejected_missing,
            Err(UNORDERED) => &mut rejected_out_of_order,
            Err(error) => return Err(error),
        };
        *counter = counter.checked_add(1).ok_or(LoopError::Overflow)?;
    }
    let [compute, sign, commit, send, tick_to_ack, t3_minus_t1, t4_minus_t3] = columns;
    let distribution = |values: Vec<u64>| {
        if values.is_empty() {
            Ok(None)
        } else {
            summarize(values).map(Some)
        }
    };
    let compute = distribution(compute)?;
    Ok(StageReport {
        label: BOX_TO_VENUE_LABEL,
        samples: compute.map_or(0, |q| q.count),
        rejected_missing,
        rejected_out_of_order,
        behind_backlog,
        compute,
        sign: distribution(sign)?,
        commit: distribution(commit)?,
        send: distribution(send)?,
        tick_to_ack: distribution(tick_to_ack)?,
        t3_minus_t1: distribution(t3_minus_t1)?,
        t4_minus_t3: distribution(t4_minus_t3)?,
    })
}

/// Maximum tick-to-ack p95 in nanoseconds.
pub const GUARD_TICK_TO_ACK_P95_NS: u64 = 40_000_000;
/// Maximum internal p95 in nanoseconds.
pub const GUARD_T3_MINUS_T1_P95_NS: u64 = 15_000_000;
/// Evidence required to evaluate latency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardPolicy {
    min_samples: u64,
    max_rejected_missing: u64,
    max_rejected_out_of_order: u64,
}
impl GuardPolicy {
    /// Require a positive number of complete samples and bound each rejection count.
    pub fn new(
        min_samples: u64,
        max_rejected_missing: u64,
        max_rejected_out_of_order: u64,
    ) -> Result<Self> {
        if min_samples == 0 {
            return Err(LoopError::Invalid("min_samples must be positive"));
        }
        Ok(Self {
            min_samples,
            max_rejected_missing,
            max_rejected_out_of_order,
        })
    }
    /// Acceptance policy requiring complete ordered stamps on every submit.
    pub fn strict(min_samples: u64) -> Result<Self> {
        Self::new(min_samples, 0, 0)
    }
}
/// Outcome of a latency guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardStatus {
    /// Evidence meets the policy and latency limit.
    Pass,
    /// Enough complete samples demonstrate a breach.
    Fail,
    /// Evidence is insufficient to pass judgment.
    Inconclusive,
}
/// Latency guard results and backlog context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardVerdict {
    /// Tick-to-ack guard.
    pub tick_to_ack: GuardStatus,
    /// Receipt-to-signing guard.
    pub internal: GuardStatus,
    /// Combined guard outcome.
    pub overall: GuardStatus,
    /// At least one valid sample waited behind the backlog.
    pub backlog_flagged: bool,
}
/// Evaluate the box-to-venue guards against the evidence policy.
pub fn guard_verdict(report: &StageReport, policy: &GuardPolicy) -> GuardVerdict {
    use GuardStatus::{Fail, Inconclusive, Pass};
    let evaluate = |distribution: Option<Quantiles>, limit| match distribution {
        None => Inconclusive,
        Some(_) if report.samples < policy.min_samples => Inconclusive,
        Some(q) if q.p95_ns > limit => Fail,
        Some(_)
            if report.rejected_missing > policy.max_rejected_missing
                || report.rejected_out_of_order > policy.max_rejected_out_of_order =>
        {
            Inconclusive
        }
        Some(_) => Pass,
    };
    let tick_to_ack = evaluate(report.tick_to_ack, GUARD_TICK_TO_ACK_P95_NS);
    let internal = evaluate(report.t3_minus_t1, GUARD_T3_MINUS_T1_P95_NS);
    let overall = match (tick_to_ack, internal) {
        (Fail, _) | (_, Fail) => Fail,
        (Inconclusive, _) | (_, Inconclusive) => Inconclusive,
        (Pass, Pass) => Pass,
    };
    GuardVerdict {
        tick_to_ack,
        internal,
        overall,
        backlog_flagged: report.behind_backlog > 0,
    }
}
