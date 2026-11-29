//! Sample current local UTC and check it against bounded monotonic intervals.
//! Runtime-only owner state; never an exchange clock qualification or send lease.
use crate::{Error, Result};
#[cfg(any(feature = "paired-stream", feature = "auto-strategy", test))]
use pm_clock::PAIR_UNCERTAINTY;
use pm_clock::{Fault, Point, Sample, MAX_AGE, SECOND};
use std::{
    cell::Cell,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timeline {
    sample: Sample,
    anchor_elapsed_ns: u64,
    last_wall_ns: u64,
    last_elapsed_ns: u64,
    floor_ms: u64,
    fault: Option<Fault>,
}
fn sample(wall_ns: u64) -> Sample {
    Sample {
        sent_ns: wall_ns,
        received_ns: wall_ns,
        elapsed_ns: 0,
        seconds: wall_ns / SECOND,
    }
}
impl Timeline {
    fn new(wall_ns: u64, elapsed_ns: u64, floor_ms: u64) -> pm_clock::Result<Self> {
        let mut value = Self {
            sample: sample(wall_ns),
            anchor_elapsed_ns: elapsed_ns,
            last_wall_ns: wall_ns,
            last_elapsed_ns: elapsed_ns,
            floor_ms,
            fault: None,
        };
        value.observe(wall_ns, elapsed_ns)?;
        Ok(value)
    }
    fn next(&self, wall_ns: u64, elapsed_ns: u64) -> pm_clock::Result<Self> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        if wall_ns < self.last_wall_ns || elapsed_ns < self.last_elapsed_ns {
            return Err(Fault::ClockStep);
        }
        let age = elapsed_ns
            .checked_sub(self.anchor_elapsed_ns)
            .ok_or(Fault::ClockStep)?;
        // Validate the old anchor first. Refresh cannot excuse a step or stall.
        self.sample.at(Point {
            wall_ns,
            elapsed_ns: age,
        })?;
        let mut next = *self;
        next.last_wall_ns = wall_ns;
        next.last_elapsed_ns = elapsed_ns;
        if age >= MAX_AGE / 2 {
            next.sample = sample(wall_ns);
            next.anchor_elapsed_ns = elapsed_ns;
        }
        Ok(next)
    }
    fn observe(&mut self, wall_ns: u64, elapsed_ns: u64) -> pm_clock::Result<u64> {
        match self.next(wall_ns, elapsed_ns) {
            Ok(next) => {
                *self = next;
                Ok((wall_ns / 1_000_000).max(self.floor_ms))
            }
            Err(fault) => {
                self.fault = Some(fault);
                Err(fault)
            }
        }
    }
}
fn code(fault: Fault) -> &'static str {
    match fault {
        Fault::ClockStep => "paired-local-clock-step",
        Fault::Stale => "paired-local-clock-stale",
        Fault::Overflow => "paired-local-clock-overflow",
        _ => "paired-local-clock-uncertain",
    }
}
fn capture(start: Instant) -> pm_clock::Result<(u64, u64)> {
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Fault::ClockStep)?;
    Ok((
        u64::try_from(wall.as_nanos()).map_err(|_| Fault::Overflow)?,
        u64::try_from(start.elapsed().as_nanos()).map_err(|_| Fault::Overflow)?,
    ))
}
pub(crate) struct Clock {
    started: Instant,
    timeline: Cell<Timeline>,
}
impl Clock {
    pub fn new(floor_ms: u64) -> Result<Self> {
        let started = Instant::now();
        let (wall, elapsed) = capture(started).map_err(|f| Error::Invalid(code(f)))?;
        let timeline =
            Timeline::new(wall, elapsed, floor_ms).map_err(|f| Error::Invalid(code(f)))?;
        Ok(Self {
            started,
            timeline: Cell::new(timeline),
        })
    }
    pub fn now(&self) -> Result<u64> {
        let mut timeline = self.timeline.get();
        if let Some(fault) = timeline.fault {
            return Err(Error::Invalid(code(fault)));
        }
        let result =
            capture(self.started).and_then(|(wall, elapsed)| timeline.observe(wall, elapsed));
        if let Err(fault) = result {
            timeline.fault = Some(fault);
        }
        self.timeline.set(timeline);
        result.map_err(|f| Error::Invalid(code(f)))
    }
    #[cfg(any(feature = "paired-stream", feature = "auto-strategy"))]
    pub fn view(&self) -> serde_json::Value {
        let t = self.timeline.get();
        serde_json::json!({"mode":"sampled-local-utc","pair_uncertainty_ns":PAIR_UNCERTAINTY,
            "max_anchor_age_ns":MAX_AGE,"anchor_wall_ns":t.sample.received_ns,
            "sampled_wall_ns":t.last_wall_ns,"journal_floor_ms":t.floor_ms,
            "fault":t.fault.map(code),"exchange_qualified":false})
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
    use super::*;
    const BASE: u64 = 1_795_887_760_000_000_000;

    #[test]
    fn valid_receipt_can_outpace_the_old_fixed_projection() {
        let received = 1_795_887_785_428_234_000;
        let elapsed = 25_426_900_000;
        let current_wall = 1_795_887_785_428_900_000;
        assert!(received / 1_000_000 > (BASE + elapsed) / 1_000_000);
        let mut clock = Timeline::new(BASE, 0, 0).unwrap();
        let now = clock.observe(current_wall, elapsed).unwrap();
        assert_eq!(now, 1_795_887_785_428);
        assert!(received / 1_000_000 <= now);
    }
    #[test]
    fn sustained_slew_refreshes_only_valid_anchors_and_keeps_fractional_time() {
        let base = BASE + 999_500;
        let mut clock = Timeline::new(base, 0, 0).unwrap();
        for seconds in 1..=3600 {
            let elapsed = seconds * SECOND;
            let wall = base + elapsed + elapsed / 2000;
            assert_eq!(clock.observe(wall, elapsed).unwrap(), wall / 1_000_000);
            assert!(elapsed - clock.anchor_elapsed_ns < MAX_AGE / 2);
        }
    }
    #[test]
    fn steps_and_stale_anchors_latch_before_refresh() {
        for (wall, elapsed, expected) in [
            (BASE - 1, 1, Fault::ClockStep),
            (
                BASE + 15 * SECOND + PAIR_UNCERTAINTY + 1,
                15 * SECOND,
                Fault::ClockStep,
            ),
            (BASE + MAX_AGE + 1, MAX_AGE + 1, Fault::Stale),
        ] {
            let mut clock = Timeline::new(BASE, 0, 0).unwrap();
            assert_eq!(clock.observe(wall, elapsed), Err(expected));
            assert_eq!(clock.sample.received_ns, BASE);
            assert_eq!(clock.last_wall_ns, BASE);
            assert_eq!(clock.observe(BASE + SECOND, SECOND), Err(expected));
        }
        let mut clock = Timeline::new(BASE, 100, 0).unwrap();
        assert_eq!(clock.observe(BASE + 1, 99), Err(Fault::ClockStep));
    }
    #[test]
    fn journal_floor_preserves_order_without_qualifying_an_invalid_clock_pair() {
        let floor = BASE / 1_000_000 + 1000;
        let mut clock = Timeline::new(BASE, 0, floor).unwrap();
        assert_eq!(clock.observe(BASE + 1, 1).unwrap(), floor);
        assert_eq!(
            clock.observe(BASE + 2 * SECOND, 2 * SECOND).unwrap(),
            floor + 1000
        );
        assert_eq!(
            clock.observe(BASE + 3 * SECOND, 2 * SECOND + 1),
            Err(Fault::ClockStep)
        );
    }
}
