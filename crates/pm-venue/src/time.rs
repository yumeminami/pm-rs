//! Whole-second samples and process-local send leases. No credentials are used.
//! See ENGINE_SLICE, Exchange clock qualification, for policy and trust bounds.
use crate::{require, Error, Result};
use serde::{Deserialize, Serialize};
use std::time::{Instant, SystemTime};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TimeFault {
    Pending,
    Transport,
    Bound,
    Http,
    Encoding,
    Overflow,
    ClockStep,
    Slow,
    Stale,
    Skew,
    Uncertain,
}
impl From<pm_clock::Fault> for TimeFault {
    fn from(f: pm_clock::Fault) -> Self {
        match f {
            pm_clock::Fault::Overflow => Self::Overflow,
            pm_clock::Fault::ClockStep => Self::ClockStep,
            pm_clock::Fault::Slow => Self::Slow,
            pm_clock::Fault::Stale => Self::Stale,
            pm_clock::Fault::Skew => Self::Skew,
            pm_clock::Fault::Uncertain | pm_clock::Fault::Deadline => Self::Uncertain,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TimeBinding {
    pub version: u8,
    pub origin: String,
    pub provider: [u8; 32],
    pub policy_sha256: [u8; 32],
}
impl TimeBinding {
    pub fn new(origin: &str) -> Result<Self> {
        let e = crate::orders::endpoint(origin)?;
        let policy = serde_json::json!({"version":1,"path":"/time","body_limit":64,"connect_seconds":2,"call_seconds":3,
            "max_rtt_ns":pm_clock::MAX_RTT,"max_age_ns":pm_clock::MAX_AGE,"pair_uncertainty_ns":pm_clock::PAIR_UNCERTAINTY,
            "max_skew_ns":pm_clock::MAX_SKEW,"max_width_ns":pm_clock::MAX_WIDTH,"drift_ppm":500});
        Ok(Self {
            version: 1,
            origin: crate::orders::canonical(&e),
            provider: e.identity,
            policy_sha256: pm_codec::sha256(&serde_json::to_vec(&policy).map_err(Error::Json)?),
        })
    }
    pub fn validate(&self) -> Result<()> {
        require(*self == Self::new(&self.origin)?, "clock binding")
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TimePoint {
    pub wall_ns: u64,
    pub elapsed_ns: u64,
}
impl TimePoint {
    pub fn core(self) -> pm_clock::Point {
        pm_clock::Point {
            wall_ns: self.wall_ns,
            elapsed_ns: self.elapsed_ns,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TimeObservation {
    pub provider: [u8; 32],
    pub sent_ns: u64,
    pub received_ns: u64,
    pub elapsed_ns: u64,
    pub status: u16,
    pub length: usize,
    pub sha256: [u8; 32],
    pub seconds: Option<u64>,
    pub fault: Option<TimeFault>,
}
impl TimeObservation {
    pub fn sample(
        &self,
        binding: &TimeBinding,
    ) -> Result<core::result::Result<pm_clock::Sample, TimeFault>> {
        binding.validate()?;
        require(
            self.provider == binding.provider && self.length <= 64 && self.sha256 != [0; 32],
            "clock response binding",
        )?;
        if let Some(fault) = self.fault {
            require(self.seconds.is_none(), "clock failure has timestamp")?;
            require(
                match fault {
                    TimeFault::Transport | TimeFault::Bound => {
                        self.status == 0 && self.length == 0 && self.sha256 == pm_codec::sha256(&[])
                    }
                    TimeFault::Http => (100..=599).contains(&self.status) && self.status != 200,
                    TimeFault::Encoding => self.status == 200,
                    _ => false,
                },
                "clock failure class",
            )?;
            return Ok(Err(fault));
        }
        require(self.status == 200 && self.length > 0, "clock success proof")?;
        let seconds = self
            .seconds
            .ok_or(Error::Field("missing clock timestamp"))?;
        require(
            seconds > 0 && i64::try_from(seconds).is_ok(),
            "clock int64 timestamp",
        )?;
        let sample = pm_clock::Sample {
            sent_ns: self.sent_ns,
            received_ns: self.received_ns,
            elapsed_ns: self.elapsed_ns,
            seconds,
        };
        Ok(sample
            .at(pm_clock::Point {
                wall_ns: self.received_ns,
                elapsed_ns: 0,
            })
            .map(|_| sample)
            .map_err(TimeFault::from))
    }
}
pub fn wall_time_ns() -> Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| Error::Field("clock before epoch"))?
            .as_nanos(),
    )
    .map_err(|_| Error::Field("clock nanoseconds overflow"))
}
// Not serializable: a journal can retain the sample, never this runtime anchor.
#[derive(Clone)]
pub struct TimeLease {
    pub(crate) sample: pm_clock::Sample,
    pub(crate) received: Instant,
    pub(crate) provider: [u8; 32],
    pub(crate) window: Option<(u64, u64, u64)>,
    #[cfg(test)]
    pub(crate) points: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<TimePoint>>>,
}
impl TimeLease {
    pub fn point(&self) -> Result<TimePoint> {
        #[cfg(test)]
        if let Some(point) = self
            .points
            .lock()
            .map_err(|_| Error::Field("test clock lock"))?
            .pop_front()
        {
            return Ok(point);
        }
        let elapsed_ns = u64::try_from(self.received.elapsed().as_nanos())
            .map_err(|_| Error::Field("clock elapsed overflow"))?;
        Ok(TimePoint {
            wall_ns: wall_time_ns()?,
            elapsed_ns,
        })
    }
    pub fn bounds(&self) -> Result<pm_clock::Bounds> {
        let bounds = self
            .sample
            .at(self.point()?.core())
            .map_err(|_| Error::Field("runtime clock unqualified"))?;
        if let Some((start, end, lead)) = self.window {
            require(bounds.lower_ns >= start, "dispatch market not started")?;
            bounds
                .permit_before(end, lead)
                .map_err(|_| Error::Field("dispatch market deadline"))?;
        }
        Ok(bounds)
    }
    pub(crate) fn for_window(&self, start: u64, end: u64, lead: u64) -> Result<Self> {
        require(start > 0 && end > start && lead > 0, "dispatch window")?;
        let mut clock = self.clone();
        clock.window = Some((start, end, lead));
        clock.bounds()?;
        Ok(clock)
    }
    pub fn timestamp(&self) -> Result<u64> {
        self.bounds()?
            .midpoint_seconds()
            .map_err(|_| Error::Field("clock midpoint"))
    }
    pub fn provider(&self) -> [u8; 32] {
        self.provider
    }
}
