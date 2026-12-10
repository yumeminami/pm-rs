//! Replayable clock decisions, never a recovered runtime send lease.
use crate::{model::Account, require, Error, Result};
use pm_venue::{TimeBinding, TimeFault, TimeObservation, TimePoint};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tracking {
    pub binding: TimeBinding,
    pub generation: u64,
    pub as_of_ns: u64,
    pub elapsed_ns: u64,
    pending: bool,
    last: Option<TimeObservation>,
    bounds_ns: Option<[u64; 2]>,
    offset_ns: Option<[i64; 2]>,
    fault: Option<TimeFault>,
}
impl Tracking {
    pub fn bounds(&self) -> Option<pm_clock::Bounds> {
        if !self.ready() {
            return None;
        }
        let [lower_ns, upper_ns] = self.bounds_ns?;
        Some(pm_clock::Bounds { lower_ns, upper_ns })
    }
    pub fn last_point(&self) -> TimePoint {
        TimePoint {
            wall_ns: self.as_of_ns,
            elapsed_ns: self.elapsed_ns,
        }
    }
    pub fn ready(&self) -> bool {
        !self.pending && self.fault.is_none() && self.bounds_ns.is_some()
    }
    pub fn view(&self) -> serde_json::Value {
        serde_json::json!({"gate":if self.ready(){"Checked"}else{"Held"},"state":self})
    }
    fn check(&mut self, point: TimePoint) -> Result<()> {
        let old_fault = self.fault;
        let outcome = if point.wall_ns < self.as_of_ns || point.elapsed_ns < self.elapsed_ns {
            Err(TimeFault::ClockStep)
        } else {
            self.last
                .as_ref()
                .ok_or(Error::Invalid("clock check without sample"))?
                .sample(&self.binding)?
                .and_then(|sample| sample.at(point.core()).map_err(TimeFault::from))
        };
        self.as_of_ns = self.as_of_ns.max(point.wall_ns);
        self.elapsed_ns = self.elapsed_ns.max(point.elapsed_ns);
        self.bounds_ns = None;
        self.offset_ns = None;
        match outcome {
            Ok(bounds) if old_fault.is_none() => {
                self.bounds_ns = Some([bounds.lower_ns, bounds.upper_ns]);
                let (lo, hi) = bounds
                    .offsets(point.wall_ns)
                    .map_err(|_| Error::Invalid("clock offset overflow"))?;
                self.offset_ns = Some([
                    i64::try_from(lo).map_err(|_| Error::Invalid("clock offset width"))?,
                    i64::try_from(hi).map_err(|_| Error::Invalid("clock offset width"))?,
                ]);
            }
            Err(fault) => self.fault = Some(fault),
            _ => {}
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub enum Event {
    Bind {
        at_ns: u64,
        binding: TimeBinding,
    },
    Begin {
        at_ns: u64,
        generation: u64,
    },
    Round {
        generation: u64,
        observation: TimeObservation,
    },
    Check {
        generation: u64,
        point: TimePoint,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub clock: Event,
    decision: Tracking,
}
impl Record {
    pub(crate) fn qualified_check(&self) -> bool {
        matches!(self.clock, Event::Check { .. }) && self.decision.ready()
    }
}
impl Account {
    pub fn clock_ready(&self) -> bool {
        self.clock.as_ref().is_none_or(Tracking::ready)
    }
    fn next_clock(&self, event: &Event) -> Result<Tracking> {
        require(
            self.opening.version >= 4,
            "clock requires authenticated account",
        )?;
        if let Event::Bind { at_ns, binding } = event {
            require(self.clock.is_none(), "clock already bound")?;
            binding.validate()?;
            require(
                self.opening
                    .clob
                    .as_ref()
                    .is_some_and(|c| c.origin == binding.origin),
                "clock/account origin mismatch",
            )?;
            return Ok(Tracking {
                binding: binding.clone(),
                generation: 0,
                as_of_ns: *at_ns,
                elapsed_ns: 0,
                pending: false,
                last: None,
                bounds_ns: None,
                offset_ns: None,
                fault: Some(TimeFault::Pending),
            });
        }
        let mut next = self
            .clock
            .clone()
            .ok_or(Error::Invalid("clock not bound"))?;
        match event {
            Event::Begin { at_ns, generation } => {
                require(
                    next.generation.checked_add(1) == Some(*generation),
                    "clock generation",
                )?;
                next.generation = *generation;
                next.as_of_ns = *at_ns;
                next.elapsed_ns = 0;
                next.pending = true;
                next.last = None;
                next.bounds_ns = None;
                next.offset_ns = None;
                next.fault = Some(TimeFault::Pending);
            }
            Event::Round {
                generation,
                observation,
            } => {
                require(
                    next.pending && *generation == next.generation,
                    "clock round context",
                )?;
                let sample = observation.sample(&next.binding)?;
                next.pending = false;
                next.last = Some(observation.clone());
                next.fault = None;
                if observation.sent_ns < next.as_of_ns {
                    next.fault = Some(TimeFault::ClockStep);
                }
                if let Err(fault) = sample {
                    next.fault = Some(fault);
                }
                next.check(TimePoint {
                    wall_ns: observation.received_ns,
                    elapsed_ns: 0,
                })?;
            }
            Event::Check { generation, point } => {
                require(
                    !next.pending && next.last.is_some() && *generation == next.generation,
                    "clock check context",
                )?;
                next.check(*point)?;
            }
            Event::Bind { .. } => return Err(Error::Invalid("duplicate clock binding")),
        }
        Ok(next)
    }
    pub fn plan_clock(&self, event: Event) -> Result<Record> {
        Ok(Record {
            decision: self.next_clock(&event)?,
            clock: event,
        })
    }
    pub fn apply_clock(&mut self, record: &Record) -> Result<()> {
        let expected = self.next_clock(&record.clock)?;
        require(
            expected == record.decision,
            "clock decision differs from evidence",
        )?;
        self.clock = Some(expected);
        Ok(())
    }
}
