//! Job: Describe elapsed time from receipt through venue reply.
//! Why: A serial single in-flight request can hide where time was spent.
//! Guarantees: Every interval uses caller-supplied monotonic nanoseconds.
//! Failure: Missing stamps leave timing unknown and cannot justify a resend.
//! Rejected: Attributing the entire response interval to computation.
//! Design: DESIGN.md section 14.7

use crate::error::{LoopError, Result};
use crate::latest::MonoNs;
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
}
/// Determine elapsed time for each stage.
pub fn stage_deltas(_stamps: &StageStamps) -> Result<StageDeltas> {
    Err(LoopError::Unimplemented("latency::stage_deltas"))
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
/// Summarize latency samples by nearest rank.
pub fn quantiles(_samples: &[u64]) -> Result<Quantiles> {
    Err(LoopError::Unimplemented("latency::quantiles"))
}
