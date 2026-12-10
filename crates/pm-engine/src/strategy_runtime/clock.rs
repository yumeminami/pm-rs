//! Sample current local UTC and check it against bounded monotonic intervals.
//! Runtime-only owner state; never an exchange clock qualification or send lease.
use crate::{Error, Result};
#[cfg(any(feature = "paired-stream", feature = "auto-strategy", test))]
use pm_clock::PAIR_UNCERTAINTY;
use pm_clock::{Fault, Point, Sample, MAX_AGE, SECOND};
use std::{
    cell::Cell,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_CAPTURE_SPAN: Duration = Duration::from_millis(2);
const CAPTURE_ATTEMPTS: usize = 4;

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
fn capture_pair(
    mut elapsed: impl FnMut() -> Duration,
    mut wall: impl FnMut() -> pm_clock::Result<Duration>,
) -> pm_clock::Result<(u64, u64)> {
    for _ in 0..CAPTURE_ATTEMPTS {
        let before = elapsed();
        let utc = wall()?;
        let span = elapsed().checked_sub(before).ok_or(Fault::ClockStep)?;
        // A scheduler delay between the reads is not evidence of a UTC step.
        // Only use samples with a bounded skew, centered on the UTC read.
        if span <= MAX_CAPTURE_SPAN {
            let midpoint = span
                .checked_div(2)
                .and_then(|half| before.checked_add(half))
                .ok_or(Fault::Overflow)?;
            return Ok((
                u64::try_from(utc.as_nanos()).map_err(|_| Fault::Overflow)?,
                u64::try_from(midpoint.as_nanos()).map_err(|_| Fault::Overflow)?,
            ));
        }
    }
    Err(Fault::Uncertain)
}
fn capture(start: Instant) -> pm_clock::Result<(u64, u64)> {
    capture_pair(
        || start.elapsed(),
        || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Fault::ClockStep)
        },
    )
}
#[cfg(feature = "auto-strategy")]
pub(crate) fn is_local_clock_fault(error: &Error) -> bool {
    matches!(
        error,
        Error::Invalid(
            "paired-local-clock-step"
                | "paired-local-clock-stale"
                | "paired-local-clock-uncertain"
                | "paired-local-clock-overflow"
        )
    )
}
#[cfg(all(unix, feature = "auto-strategy"))]
fn sample_during(
    interval: Duration,
    sample: impl FnMut() -> Result<()> + Send,
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    let mut sample = sample;
    sample()?;
    std::thread::scope(|scope| {
        let (done, wait) = channel::<()>();
        let watcher = std::thread::Builder::new()
            .name("wvm-drain-clock".into())
            .spawn_scoped(scope, move || {
                while let Err(RecvTimeoutError::Timeout) = wait.recv_timeout(interval) {
                    sample()?;
                }
                sample()
            })?;
        let result = write();
        drop(done);
        watcher
            .join()
            .map_err(|_| Error::Invalid("WVM drain clock worker"))??;
        result
    })
}

#[cfg(all(test, unix, feature = "auto-strategy"))]
#[test]
fn checkpoint_observes_clock_during_write_and_propagates_fault() {
    let (sent, received) = std::sync::mpsc::channel();
    let mut samples = 0;
    let result = sample_during(
        Duration::from_millis(1),
        || {
            samples += 1;
            if samples == 3 {
                sent.send(())
                    .map_err(|_| Error::Invalid("test clock channel"))?;
                return Err(Error::Invalid("paired-local-clock-step"));
            }
            Ok(())
        },
        || {
            received
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| Error::Invalid("missing independent clock sample"))
        },
    );
    assert!(matches!(
        result,
        Err(Error::Invalid("paired-local-clock-step"))
    ));
}

#[cfg(all(test, unix, feature = "auto-strategy"))]
#[test]
#[ignore = "waits beyond the live strategy clock's 30-second freshness bound"]
fn drain_checkpoint_longer_than_clock_lease_keeps_observing() -> Result<()> {
    let mut clock = Clock::new(0)?;
    clock.during_checkpoint(|| {
        std::thread::sleep(Duration::from_secs(35));
        Ok(())
    })?;
    clock.now()?;
    Ok(())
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
    /// Keep observing the same wall/monotonic pair while a drained owner waits for disk.
    #[cfg(all(unix, feature = "auto-strategy"))]
    pub(crate) fn during_checkpoint(&mut self, write: impl FnOnce() -> Result<()>) -> Result<()> {
        sample_during(
            Duration::from_secs(1),
            move || self.now().map(|_| ()),
            write,
        )
    }
    pub fn now(&self) -> Result<u64> {
        let mut timeline = self.timeline.get();
        if let Some(fault) = timeline.fault {
            return Err(Error::Invalid(code(fault)));
        }
        let result = capture(self.started).and_then(|(wall, elapsed)| {
            let result = timeline.observe(wall, elapsed);
            if let Err(fault) = result {
                eprintln!(
                    "Local UTC sample rejected | {} | anchor_wall_ns={} sampled_wall_ns={} anchor_mono_ns={} sampled_mono_ns={}",
                    code(fault), timeline.sample.received_ns, wall, timeline.anchor_elapsed_ns, elapsed
                );
            }
            result
        });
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
    fn preemption_between_time_reads_is_retried_before_qualifying_the_sample() {
        let mut elapsed = [10, 83_000_000, 83_000_100, 83_000_300].into_iter();
        let mut wall = [BASE + 11, BASE + 83_000_200].into_iter();
        let pair = capture_pair(
            || Duration::from_nanos(elapsed.next().unwrap()),
            || Ok(Duration::from_nanos(wall.next().unwrap())),
        )
        .unwrap();
        assert_eq!(pair, (BASE + 83_000_200, 83_000_200));
        let mut clock = Timeline::new(BASE, 0, 0).unwrap();
        assert!(clock.observe(pair.0, pair.1).is_ok());
    }

    #[test]
    fn repeated_preemption_produces_no_clock_sample() {
        let mut elapsed = (0..).map(|i| Duration::from_millis(i * 60));
        assert_eq!(
            capture_pair(
                || elapsed.next().unwrap(),
                || Ok(Duration::from_nanos(BASE))
            ),
            Err(Fault::Uncertain)
        );
    }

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
