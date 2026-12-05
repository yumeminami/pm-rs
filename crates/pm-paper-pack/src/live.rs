//! Provide the feature-gated clock source that owns the serve lifecycle until
//! the live feed adapter supplies public observations. A clock alone leaves
//! accounts paused. Rejected: simulated feed health or a separate serve loop.
use crate::{
    config::Config,
    guard::Probes,
    registry::{wall_ms, RUNTIME_SHA},
    runner::{self, Exit, Options},
};
use pm_strategy::Event;
use std::{io, path::Path, thread, time::Duration};

pub fn serve(config: &Config, digest: &str, state: &Path) -> io::Result<Exit> {
    let mut last = None;
    let ticks = std::iter::from_fn(|| {
        if last.is_some() {
            thread::sleep(Duration::from_millis(250));
        }
        Some(wall_ms().map(|wall| {
            let at_ms = wall.max(last.unwrap_or_default());
            last = Some(at_ms);
            Event::Tick { at_ms }
        }))
    });
    runner::run(
        config,
        digest,
        state,
        ticks,
        Options {
            probes: Probes::default(),
            runtime: RUNTIME_SHA,
            mode: "live",
        },
    )
}
