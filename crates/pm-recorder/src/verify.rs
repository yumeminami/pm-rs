//! Structural/semantic integrity, not profitability or uninterrupted coverage.
use crate::{format::*, require, Result};
use pm_feeds::{
    BookTracker, LifecycleRequest, MarketData, ReferenceFact, ReferenceTracker, StreamEvent,
};
use pm_journal::{FactArchive, FrameReader};
use serde::Serialize;
use std::{collections::BTreeMap, io::Write, path::Path};

#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub struct BookReport {
    fold_errors: BTreeMap<String, u64>,
    max_owner_delay_ns: u64,
    frames: u64,
    connections: u64,
    gaps: u64,
    snapshots: u64,
    invalid_frames: u64,
    first_received_ns: Option<u64>,
    last_received_ns: Option<u64>,
    max_arrival_gap_ns: u64,
    #[serde(skip)]
    last_mono: Option<u64>,
}
#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub struct ReferenceReport {
    frames: u64,
    points: u64,
    snapshots: u64,
    max_live_age_ms: u64,
    max_arrival_gap_ns: u64,
    #[serde(skip)]
    last_mono: Option<u64>,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub complete: bool,
    pub end_reason: Option<EndReason>,
    pub discarded_deliveries: u64,
    pub mode: Mode,
    pub records: u64,
    pub segments: usize,
    pub payload_sha256: String,
    pub first_observed_ns: u64,
    pub last_observed_ns: u64,
    pub elapsed_mono_ns: u64,
    pub utc_regressions: u64,
    pub discovery_responses: u64,
    pub discovery_failures: u64,
    pub markets: u64,
    pub books: BTreeMap<String, BookReport>,
    pub reference_series: BTreeMap<String, ReferenceReport>,
    pub reference_generations: u64,
    pub reference_terminal_observations: u64,
    pub strategy_qualified: bool,
    pub fill_calibrated: bool,
}
fn add(value: &mut u64, by: u64) -> Result<()> {
    *value = value.checked_add(by).ok_or("report counter overflow")?;
    Ok(())
}
struct State {
    source: Option<Sources>,
    pending: Option<MarketData>,
    books: BTreeMap<(String, u8), BookTracker>,
    reference: Option<ReferenceTracker>,
    generation: u64,
    sequence: u64,
    last_mono: u64,
    first_mono: u64,
    report: Report,
}
impl State {
    fn new(segments: usize) -> Self {
        Self {
            source: None,
            pending: None,
            books: BTreeMap::new(),
            reference: None,
            generation: 0,
            sequence: 0,
            last_mono: 0,
            first_mono: 0,
            report: Report {
                complete: false,
                end_reason: None,
                discarded_deliveries: 0,
                mode: Mode::BooksOnly,
                records: 0,
                segments,
                payload_sha256: String::new(),
                first_observed_ns: 0,
                last_observed_ns: 0,
                elapsed_mono_ns: 0,
                utc_regressions: 0,
                discovery_responses: 0,
                discovery_failures: 0,
                markets: 0,
                books: BTreeMap::new(),
                reference_series: BTreeMap::new(),
                reference_generations: 0,
                reference_terminal_observations: 0,
                strategy_qualified: false,
                fill_calibrated: false,
            },
        }
    }
    fn receipt(&self, mono: u64, observed: u64) -> Result<()> {
        require(mono <= observed, "receipt after observation")
    }
    fn apply(&mut self, entry: &Entry) -> Result<()> {
        require(!self.report.complete, "record after capture end")?;
        require(
            Some(entry.ordinal) == self.report.records.checked_add(1),
            "capture ordinal",
        )?;
        require(
            entry.observed_ns > 0 && entry.observed_mono_ns >= self.last_mono,
            "capture observation clock",
        )?;
        require(
            self.source.is_some() || matches!(entry.record, Record::Start { .. }),
            "capture missing start",
        )?;
        match &entry.record {
            Record::Start { version, sources } => {
                require(
                    *version == 1 && self.source.is_none() && entry.ordinal == 1,
                    "capture start/version",
                )?;
                let config = Config {
                    version: 1,
                    mode: sources.mode,
                    symbols: sources.symbols.clone(),
                    gamma_origin: sources.gamma_origin.clone(),
                    market_endpoint: sources.market_endpoint.clone(),
                    reference_endpoint: sources.reference_endpoint.clone(),
                    market_proxy: None,
                    lifecycle_proxy: None,
                    reference_proxy: None,
                    duration_seconds: sources.duration_seconds,
                    max_bytes: sources.max_bytes,
                };
                config.validate()?;
                require(
                    [0, 500].contains(&sources.book_backpressure_wait_ms),
                    "book publication policy",
                )?;
                require(
                    config.bindings()? == (sources.book_provider, sources.reference_binding),
                    "source endpoint/binding mismatch",
                )?;
                require(
                    sources.book_provider != [0; 32]
                        && (sources.mode == Mode::Chainlink) == sources.reference_binding.is_some()
                        && sources.reference_binding != Some([0; 32]),
                    "source binding",
                )?;
                self.source = Some(sources.clone());
                self.first_mono = entry.observed_mono_ns;
                self.report.first_observed_ns = entry.observed_ns;
                self.report.mode = sources.mode;
            }
            Record::Discovery {
                received_ns,
                received_mono_ns,
                reply,
            } => {
                self.receipt(*received_mono_ns, entry.observed_mono_ns)?;
                require(*received_ns > 0, "discovery receipt")?;
                reply.validate()?;
                let LifecycleRequest::Discover { slug } = &reply.request else {
                    return Err("non-discovery capture response".into());
                };
                let source = self.source.as_ref().ok_or("source missing")?;
                require(
                    source
                        .symbols
                        .iter()
                        .any(|s| slug.starts_with(&format!("{}-updown-5m-", family(*s)))),
                    "discovery family",
                )?;
                self.pending = if reply.status == 200 && reply.fault.is_none() {
                    pm_feeds::discover_market(reply.body.as_bytes(), &source.gamma_origin, slug)
                        .ok()
                } else {
                    None
                };
                add(&mut self.report.discovery_responses, 1)?;
                if self.pending.is_none() {
                    add(&mut self.report.discovery_failures, 1)?;
                }
            }
            Record::MarketOpen { market, bindings } => {
                require(
                    self.pending.as_ref() == Some(market.as_ref()),
                    "market differs from discovery",
                )?;
                self.pending = None;
                require(
                    self.books.len() <= 6 && self.report.markets < 4096,
                    "capture market bound",
                )?;
                let source = self.source.as_ref().ok_or("source missing")?;
                for (index, binding) in bindings.iter().enumerate() {
                    require(
                        binding.version == 2
                            && binding.condition == market.condition
                            && Some(&binding.instrument) == market.instruments.get(index)
                            && binding.provider == source.book_provider,
                        "market book binding",
                    )?;
                    let key = (market.slug.clone(), u8::try_from(index)?);
                    require(!self.books.contains_key(&key), "duplicate active book")?;
                    self.books.insert(key, BookTracker::new(binding.clone())?);
                    let report_key = format!("{}/{}", market.slug, index);
                    require(
                        !self.report.books.contains_key(&report_key),
                        "repeated market subscription",
                    )?;
                    self.report.books.insert(report_key, BookReport::default());
                }
                add(&mut self.report.markets, 1)?;
            }
            Record::Book {
                slug,
                outcome,
                received_mono_ns,
                event,
            } => {
                self.receipt(*received_mono_ns, entry.observed_mono_ns)?;
                let tracker = self
                    .books
                    .get_mut(&(slug.clone(), *outcome))
                    .ok_or("unbound book")?;
                let (facts, fault) = tracker.apply_diagnosed(event)?;
                let report = self
                    .report
                    .books
                    .get_mut(&format!("{slug}/{outcome}"))
                    .ok_or("book report")?;
                if let Some(fault) = fault {
                    add(report.fold_errors.entry(fault.into()).or_default(), 1)?;
                }
                match event {
                    StreamEvent::Connected { .. } => add(&mut report.connections, 1)?,
                    StreamEvent::Gap { .. } => add(&mut report.gaps, 1)?,
                    StreamEvent::Frame { received_ns, .. } => {
                        report.max_owner_delay_ns = report
                            .max_owner_delay_ns
                            .max(entry.observed_mono_ns.saturating_sub(*received_mono_ns));
                        add(&mut report.frames, 1)?;
                        if let Some(previous) = report.last_mono {
                            require(*received_mono_ns >= previous, "book receipt order")?;
                            report.max_arrival_gap_ns = report
                                .max_arrival_gap_ns
                                .max(received_mono_ns.saturating_sub(previous));
                        }
                        report.first_received_ns.get_or_insert(*received_ns);
                        report.last_received_ns = Some(*received_ns);
                        report.last_mono = Some(*received_mono_ns);
                        add(
                            &mut report.snapshots,
                            u64::try_from(
                                facts
                                    .iter()
                                    .filter(|f| matches!(f, pm_feeds::MarketFact::Snapshot { .. }))
                                    .count(),
                            )?,
                        )?;
                        if tracker.summary()?.fault.as_deref() == Some("invalid-market-message") {
                            add(&mut report.invalid_frames, 1)?;
                        }
                    }
                }
            }
            Record::MarketClose { slug } => {
                for outcome in [0, 1] {
                    require(
                        self.books.remove(&(slug.clone(), outcome)).is_some(),
                        "closing unknown book",
                    )?;
                }
            }
            Record::Reference {
                generation,
                sequence,
                received_ns,
                received_mono_ns,
                fact,
            } => {
                self.receipt(*received_mono_ns, entry.observed_mono_ns)?;
                let source = self.source.as_ref().ok_or("source missing")?;
                require(
                    source.mode == Mode::Chainlink && *received_ns > 0,
                    "reference outside mode",
                )?;
                if *generation != self.generation {
                    require(
                        *generation > self.generation,
                        "reference generation regression",
                    )?;
                    self.reference = Some(
                        ReferenceTracker::new(&source.symbols).map_err(|_| "reference symbols")?,
                    );
                    self.generation = *generation;
                    self.sequence = 0;
                    add(&mut self.report.reference_generations, 1)?;
                }
                require(
                    Some(*sequence) == self.sequence.checked_add(1),
                    "reference receive sequence",
                )?;
                self.reference
                    .as_mut()
                    .ok_or("reference generation zero")?
                    .apply(fact, received_ns / 1_000_000)
                    .map_err(|_| "invalid recorded reference fact")?;
                self.sequence = *sequence;
                if let ReferenceFact::Data { frame } = fact {
                    let key = format!("{}/{}", frame.symbol.as_str(), frame.channel.as_str());
                    let report = self.report.reference_series.entry(key).or_default();
                    add(&mut report.frames, 1)?;
                    add(&mut report.points, u64::try_from(frame.points.len())?)?;
                    if frame.snapshot {
                        add(&mut report.snapshots, 1)?;
                    } else {
                        for point in &frame.points {
                            report.max_live_age_ms = report
                                .max_live_age_ms
                                .max((received_ns / 1_000_000).saturating_sub(point.at_ms));
                        }
                    }
                    if let Some(previous) = report.last_mono {
                        require(*received_mono_ns >= previous, "reference receipt order")?;
                        report.max_arrival_gap_ns = report
                            .max_arrival_gap_ns
                            .max(received_mono_ns.saturating_sub(previous));
                    }
                    report.last_mono = Some(*received_mono_ns);
                }
            }
            Record::ReferenceStatus {
                terminal, fault, ..
            } => {
                require(
                    self.report.mode == Mode::Chainlink
                        && fault.as_ref().is_none_or(|s| {
                            s.len() <= 64 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                        }),
                    "reference status",
                )?;
                if *terminal {
                    add(&mut self.report.reference_terminal_observations, 1)?;
                }
            }
            Record::End {
                reason,
                discarded_deliveries,
            } => {
                require(self.books.is_empty(), "end with active book subscriptions")?;
                self.report.complete = true;
                self.report.end_reason = Some(*reason);
                self.report.discarded_deliveries = *discarded_deliveries;
            }
        }
        if entry.observed_ns < self.report.last_observed_ns {
            add(&mut self.report.utc_regressions, 1)?;
        }
        self.last_mono = entry.observed_mono_ns;
        self.report.last_observed_ns = entry.observed_ns;
        self.report.records = entry.ordinal;
        self.report.elapsed_mono_ns = entry.observed_mono_ns.saturating_sub(self.first_mono);
        Ok(())
    }
}

pub fn inspect(dir: &Path, mut export: Option<&mut dyn Write>) -> Result<Report> {
    let archive = FactArchive::open(dir, RUN_ID)?;
    let mut state = State::new(archive.segment_count());
    let mut reader = FrameReader::new(archive.reader());
    let mut hash = pm_codec::Sha256State::default();
    while let Some(frame) = reader.next_record()? {
        if frame.header.kind == 1024 {
            continue;
        }
        require(frame.header.kind == KIND, "foreign fact in capture")?;
        hash.update(frame.payload)
            .map_err(|_| "capture hash length")?;
        let batch: Batch = serde_json::from_slice(frame.payload)?;
        require(
            batch.recorder_version == 1
                && !batch.records.is_empty()
                && batch.records.len() <= MAX_BATCH_RECORDS,
            "capture batch contract",
        )?;
        let last = batch.records.last().ok_or("empty capture batch")?;
        require(
            frame.header.utc_ns == last.observed_ns
                && frame.header.mono_ns == last.observed_mono_ns,
            "batch clock binding",
        )?;
        for entry in &batch.records {
            state.apply(entry)?;
            if let Some(file) = &mut export {
                serde_json::to_writer(&mut **file, entry)?;
                file.write_all(b"\n")?;
            }
        }
    }
    require(state.source.is_some(), "empty capture")?;
    state.report.payload_sha256 = hex::encode(hash.digest());
    Ok(state.report)
}
