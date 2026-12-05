//! Read bounded JSONL observations in receipt order and dispatch them through
//! the same runner as serve. Invalid observations fail explicitly. Rejected:
//! loading a full recording or deriving replay timestamps from the wall clock.
use crate::{
    config::Config,
    guard::Probes,
    invalid,
    journal::bounded_line,
    runner::{self, Observation},
    wire::event,
};
use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    path::Path,
};

pub struct Events<R> {
    reader: R,
    bytes: Vec<u8>,
    line: u64,
    last_ms: Option<u64>,
    done: bool,
}

impl<R: BufRead> Events<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            bytes: Vec::new(),
            line: 0,
            last_ms: None,
            done: false,
        }
    }

    fn read(&mut self) -> io::Result<Option<Observation>> {
        self.bytes.clear();
        if bounded_line(&mut self.reader, &mut self.bytes)? == 0 {
            return Ok(None);
        }
        let decoded: event::Event = serde_json::from_slice(&self.bytes)?;
        let gap_cause = decoded.gap_cause();
        let event = decoded
            .into_core()
            .ok_or_else(|| invalid("invalid replay event"))?;
        let at = event.at_ms();
        if self.last_ms.is_some_and(|prior| at < prior) {
            return Err(invalid("replay receipt time moved backwards"));
        }
        self.last_ms = Some(at);
        Ok(Some(Observation {
            event,
            gap_cause,
            live: None,
        }))
    }
}

impl<R: BufRead> Iterator for Events<R> {
    type Item = io::Result<Observation>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        self.line = self.line.saturating_add(1);
        match self.read() {
            Ok(Some(event)) => Some(Ok(event)),
            Ok(None) => {
                self.done = true;
                None
            }
            Err(error) => {
                self.done = true;
                Some(Err(invalid(format!("replay line {}: {error}", self.line))))
            }
        }
    }
}

pub fn run(
    config: &Config,
    digest: &str,
    events: &Path,
    state: &Path,
    probes: Probes,
    runtime: &'static str,
) -> io::Result<runner::Exit> {
    let events = Events::new(BufReader::new(File::open(events)?));
    runner::run(
        config,
        digest,
        state,
        events,
        runner::Options {
            probes,
            runtime,
            mode: "replay",
        },
    )
}
