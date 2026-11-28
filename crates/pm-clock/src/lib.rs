//! Explicit-time interval arithmetic, with no clock, I/O or allocation.
//! See ENGINE_SLICE, Exchange clock qualification, for assumptions and policy.
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub const SECOND: u64 = 1_000_000_000;
pub const MAX_RTT: u64 = 2_000_000_000;
pub const MAX_AGE: u64 = 30_000_000_000;
pub const PAIR_UNCERTAINTY: u64 = 50_000_000;
pub const MAX_SKEW: i128 = 5_000_000_000;
pub const MAX_WIDTH: u64 = 4_000_000_000;
// Relative rate error of 500 ppm, rounded outwards to whole nanoseconds.
fn drift(ns: u64) -> Result<u64> {
    ns.checked_add(1_999)
        .and_then(|n| n.checked_div(2_000))
        .ok_or(Fault::Overflow)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Overflow,
    ClockStep,
    Slow,
    Stale,
    Skew,
    Uncertain,
    Deadline,
}
pub type Result<T> = core::result::Result<T, Fault>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub sent_ns: u64,
    pub received_ns: u64,
    pub elapsed_ns: u64,
    pub seconds: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub wall_ns: u64,
    pub elapsed_ns: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub lower_ns: u64,
    pub upper_ns: u64,
}
impl Bounds {
    pub fn width(self) -> Result<u64> {
        self.upper_ns
            .checked_sub(self.lower_ns)
            .ok_or(Fault::Overflow)
    }
    pub fn midpoint_seconds(self) -> Result<u64> {
        self.lower_ns
            .checked_add(self.width()?.checked_div(2).ok_or(Fault::Overflow)?)
            .and_then(|n| n.checked_div(SECOND))
            .ok_or(Fault::Overflow)
    }
    pub fn offsets(self, wall_ns: u64) -> Result<(i128, i128)> {
        Ok((
            i128::from(self.lower_ns)
                .checked_sub(i128::from(wall_ns))
                .ok_or(Fault::Overflow)?,
            i128::from(self.upper_ns)
                .checked_sub(i128::from(wall_ns))
                .ok_or(Fault::Overflow)?,
        ))
    }
    /// Upper bound for sending, lower bound for proving a fence has passed.
    /// The supplied endpoint must come from the caller's qualified metadata.
    pub fn permit_before(self, endpoint_ns: u64, request_timeout_ns: u64) -> Result<()> {
        let cutoff = endpoint_ns
            .checked_sub(request_timeout_ns)
            .and_then(|n| n.checked_sub(self.width().ok()?))
            .ok_or(Fault::Deadline)?;
        if self.upper_ns <= cutoff {
            Ok(())
        } else {
            Err(Fault::Deadline)
        }
    }
}
impl Sample {
    pub fn at(self, point: Point) -> Result<Bounds> {
        let wall_rtt = self
            .received_ns
            .checked_sub(self.sent_ns)
            .ok_or(Fault::ClockStep)?;
        let wall_age = point
            .wall_ns
            .checked_sub(self.received_ns)
            .ok_or(Fault::ClockStep)?;
        if wall_rtt.abs_diff(self.elapsed_ns) > PAIR_UNCERTAINTY
            || wall_age.abs_diff(point.elapsed_ns) > PAIR_UNCERTAINTY
        {
            return Err(Fault::ClockStep);
        }
        if self.elapsed_ns > MAX_RTT {
            return Err(Fault::Slow);
        }
        if point.elapsed_ns > MAX_AGE || wall_age > MAX_AGE {
            return Err(Fault::Stale);
        }
        let span = self
            .elapsed_ns
            .checked_add(point.elapsed_ns)
            .ok_or(Fault::Overflow)?;
        let margin = PAIR_UNCERTAINTY
            .checked_add(drift(span)?)
            .ok_or(Fault::Overflow)?;
        let lower = self
            .seconds
            .checked_mul(SECOND)
            .and_then(|n| n.checked_add(point.elapsed_ns))
            .ok_or(Fault::Overflow)?;
        let upper = lower
            .checked_add(SECOND)
            .and_then(|n| n.checked_add(self.elapsed_ns))
            .and_then(|n| n.checked_add(margin))
            .ok_or(Fault::Overflow)?;
        let bounds = Bounds {
            lower_ns: lower.checked_sub(margin).ok_or(Fault::Overflow)?,
            upper_ns: upper,
        };
        let (lo, hi) = bounds.offsets(point.wall_ns)?;
        if lo < -MAX_SKEW || hi > MAX_SKEW {
            return Err(Fault::Skew);
        }
        if bounds.width()? > MAX_WIDTH {
            return Err(Fault::Uncertain);
        }
        Ok(bounds)
    }
}
