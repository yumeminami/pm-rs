//! Durable stream boundaries are pure; offline recovery never needs credentials.
use super::{
    add,
    config::{Config, Leg, Symbol},
    sim,
    state::{Input, Reference, State},
};
use crate::{require, runtime_control as runtime, Error, Result};
use pm_feeds::{
    BookBinding, BookTracker, MarketFact, ReferenceChannel, ReferenceFact, ReferenceSymbol,
    ReferenceTracker, StreamEvent,
};
use pm_types::DepthBook;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedBinding {
    pub market: u64,
    pub leg: Leg,
    pub book: BookBinding,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bindings {
    pub version: u8,
    pub reference_provider: [u8; 32],
    pub symbols: Vec<ReferenceSymbol>,
    pub books: Vec<PairedBinding>,
}
fn symbol(s: ReferenceSymbol) -> Symbol {
    match s {
        ReferenceSymbol::Btc => Symbol::Btc,
        ReferenceSymbol::Eth => Symbol::Eth,
    }
}
impl Bindings {
    pub fn check_mode(&self, config: &Config, cycle: bool) -> Result<()> {
        require(
            self.version == 1
                && self.reference_provider != [0; 32]
                && (cycle || !self.books.is_empty())
                && self.books.len() <= 16,
            "paired source binding bounds",
        )?;
        ReferenceTracker::new(&self.symbols)
            .map_err(|_| Error::Invalid("paired reference symbols"))?;
        let mut keys = BTreeSet::new();
        let mut symbols = BTreeSet::new();
        for b in &self.books {
            b.book.validate()?;
            let m = config
                .markets
                .iter()
                .find(|m| m.id == b.market)
                .ok_or(Error::Invalid("paired source market"))?;
            require(
                b.book.version == 2
                    && b.book.instrument == m.token(b.leg)?.bytes()
                    && keys.insert((b.market, b.leg == Leg::Up)),
                "paired source instrument/duplicate",
            )?;
            symbols.insert(m.symbol);
        }
        for b in &self.books {
            require(
                self.books.iter().any(|other| {
                    other.market == b.market
                        && other.leg != b.leg
                        && other.book.condition == b.book.condition
                }),
                "paired source requires both outcomes of same condition",
            )?;
        }
        require(
            if cycle {
                symbols.is_subset(&self.symbols.iter().map(|s| symbol(*s)).collect())
            } else {
                symbols == self.symbols.iter().map(|s| symbol(*s)).collect()
            },
            "paired reference scope",
        )
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub generation: u64,
    pub online: bool,
    pub fault: Option<String>,
}
#[derive(Clone)]
pub struct Book {
    pub binding: PairedBinding,
    pub tracker: BookTracker,
    pub link: Link,
    pub fenced: bool,
}
#[derive(Clone)]
pub struct Sources {
    pub bindings: Bindings,
    pub runtime: runtime::State,
    pub reference: ReferenceTracker,
    pub reference_link: Link,
    pub reference_sequence: u64,
    pub reference_fenced: bool,
    pub books: Vec<Book>,
    pub requests: BTreeSet<String>,
}
impl Sources {
    fn new(bindings: Bindings, runtime: runtime::State) -> Result<Self> {
        let reference = ReferenceTracker::new(&bindings.symbols)
            .map_err(|_| Error::Invalid("paired reference symbols"))?;
        let books = bindings
            .books
            .iter()
            .map(|b| {
                Ok(Book {
                    binding: b.clone(),
                    tracker: BookTracker::new(b.book.clone())?,
                    link: Link::default(),
                    fenced: true,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            bindings,
            runtime,
            reference,
            reference_link: Link::default(),
            reference_sequence: 0,
            reference_fenced: true,
            books,
            requests: BTreeSet::new(),
        })
    }
    pub fn ready(&self, market: u64, leg: Leg) -> bool {
        self.reference_link.online
            && !self.reference_fenced
            && self.reference.ready()
            && self.books.iter().any(|b| {
                b.binding.market == market
                    && b.binding.leg == leg
                    && b.link.online
                    && !b.fenced
                    && b.tracker.generation() == b.link.generation
                    && b.tracker.ready()
            })
    }
    pub fn link(&self, source: usize) -> Result<&Link> {
        if source == 0 {
            Ok(&self.reference_link)
        } else {
            Ok(&self
                .books
                .get(source.saturating_sub(1))
                .ok_or(Error::Invalid("paired book source"))?
                .link)
        }
    }
    pub fn view(&self) -> Result<serde_json::Value> {
        let mut books = Vec::new();
        for b in &self.books {
            books.push(
                serde_json::json!({"binding":b.binding,"link":b.link,"fenced":b.fenced,
            "book":b.tracker.summary()?,"state_sha256":hex::encode(b.tracker.state_digest()?)}),
            );
        }
        Ok(
            serde_json::json!({"bindings":self.bindings,"runtime":self.runtime,"reference_link":self.reference_link,
            "reference_sequence":self.reference_sequence,"reference_fenced":self.reference_fenced,"reference_ready":self.reference.ready(),
            "reference_state":hex::encode(self.reference.state_bytes().map_err(|_|Error::Invalid("paired reference state"))?),"books":books,"requests":self.requests}),
        )
    }
}
impl State {
    fn cancel_quotes(&mut self, market: Option<u64>) -> Result<()> {
        let ids: Vec<_> = self
            .execution
            .orders()
            .values()
            .filter(|o| o.active() && market.is_none_or(|m| o.spec.market == m))
            .map(|o| o.spec.id)
            .collect();
        for id in ids {
            self.finish(id, "source_or_operator_fence")?;
        }
        Ok(())
    }
    fn reference_gap(&mut self) -> Result<()> {
        for r in self.references.values_mut() {
            *r = Reference::default();
        }
        self.cancel_quotes(None)
    }
    fn book_gap(&mut self, b: &PairedBinding) -> Result<()> {
        self.cancel_quotes(Some(b.market))?;
        let venue = self.venue_mut(b.market, b.leg)?;
        venue.depth = DepthBook::default();
        venue.matcher.gap();
        Ok(())
    }
    pub fn ingest_source(&mut self, input: &Input) -> Result<()> {
        if let Input::StreamBooks { books } = input {
            require(
                self.cycle.is_some() && *books == self.cycle_books()?,
                "paired cycle subscription scope",
            )?;
            let mut sources = self
                .sources
                .take()
                .ok_or(Error::Invalid("paired sources"))?;
            let mut bindings = sources.bindings.clone();
            bindings.books = books.clone();
            bindings.check_mode(&self.config, true)?;
            let mut old = sources.books;
            let mut next = Vec::new();
            for b in books {
                if let Some(index) = old.iter().position(|v| v.binding == *b) {
                    next.push(old.remove(index));
                } else {
                    self.book_gap(b)?;
                    next.push(Book {
                        binding: b.clone(),
                        tracker: BookTracker::new(b.book.clone())?,
                        link: Link::default(),
                        fenced: true,
                    });
                }
            }
            for removed in old {
                self.book_gap(&removed.binding)?;
            }
            sources.books = next;
            sources.bindings = bindings;
            self.sources = Some(sources);
            return Ok(());
        }
        if let Input::StreamLinks { links } = input {
            require(
                self.sources
                    .as_ref()
                    .is_some_and(|s| links.len() == s.books.len().saturating_add(1)),
                "paired link snapshot scope",
            )?;
            for (source, link) in links.iter().enumerate() {
                self.ingest_source(&Input::StreamLink {
                    source,
                    generation: link.generation,
                    online: link.online,
                    fault: link.fault.clone(),
                })?;
            }
            return Ok(());
        }
        if let Input::StreamStart { uid, bindings } = input {
            bindings.check_mode(&self.config, self.cycle.is_some())?;
            if let Some(cycle) = &self.cycle {
                require(
                    bindings
                        .symbols
                        .iter()
                        .map(|s| symbol(*s))
                        .collect::<BTreeSet<_>>()
                        == cycle.policy.symbols.iter().copied().collect(),
                    "paired cycle reference scope",
                )?;
                require(
                    bindings.books == self.cycle_books()?,
                    "paired cycle restart books",
                )?;
            }
            let previous = self.sources.as_ref().map(|s| &s.runtime);
            let next = runtime::plan(
                previous,
                runtime::State {
                    maintenance: false,
                    session: add(previous.map_or(0, |r| r.session), 1)?,
                    paused: true,
                    cancel_all: false,
                    action: runtime::Action::Start,
                    actor_uid: *uid,
                    request_id: "paired-start".into(),
                    reason: "paired streaming session".into(),
                    at: self.now,
                },
            )?
            .after;
            self.paused = true;
            self.reference_gap()?;
            for m in self.config.markets.clone() {
                self.gap(m.id)?;
            }
            self.sources = Some(Sources::new(bindings.clone(), next)?);
            return Ok(());
        }
        let mut sources = self
            .sources
            .take()
            .ok_or(Error::Invalid("paired missing streaming session"))?;
        match input {
            Input::StreamLink {
                source,
                generation,
                online,
                fault,
            } => {
                let old = sources.link(*source)?;
                require(
                    *generation >= old.generation
                        && (!online || *generation > 0)
                        && fault.as_ref().is_none_or(|s| {
                            !s.is_empty()
                                && s.len() <= 64
                                && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                        }),
                    "paired link fields",
                )?;
                let changed = *generation != old.generation;
                if *source == 0 {
                    if changed {
                        sources.reference = ReferenceTracker::new(&sources.bindings.symbols)
                            .map_err(|_| Error::Invalid("paired reference symbols"))?;
                        sources.reference_sequence = 0;
                    }
                    if changed || !online {
                        self.reference_gap()?;
                        sources.reference_fenced = true;
                    }
                    if *online && sources.reference_sequence == 0 {
                        sources.reference_fenced = false;
                    }
                    sources.reference_link = Link {
                        generation: *generation,
                        online: *online,
                        fault: fault.clone(),
                    };
                } else {
                    let b = sources
                        .books
                        .get_mut(source.saturating_sub(1))
                        .ok_or(Error::Invalid("paired book source"))?;
                    if changed || !online {
                        self.book_gap(&b.binding)?;
                        b.fenced = true;
                    }
                    if *online && b.tracker.generation() < *generation {
                        b.fenced = false;
                    }
                    b.link = Link {
                        generation: *generation,
                        online: *online,
                        fault: fault.clone(),
                    };
                }
            }
            Input::StreamReference {
                generation,
                sequence,
                received_ns,
                age_ms,
                fact,
            } => {
                let link = &sources.reference_link;
                if link.online && *generation == link.generation && !sources.reference_fenced {
                    let valid = *age_ms <= 2000
                        && *received_ns > 0
                        && *received_ns / 1_000_000 <= self.now
                        && Some(*sequence) == sources.reference_sequence.checked_add(1)
                        && sources
                            .reference
                            .apply(fact, *received_ns / 1_000_000)
                            .is_ok();
                    if !valid {
                        sources.reference_fenced = true;
                        self.reference_gap()?;
                    } else {
                        sources.reference_sequence = *sequence;
                        if let ReferenceFact::Data { frame } = fact {
                            let r = self
                                .references
                                .get_mut(&symbol(frame.symbol))
                                .ok_or(Error::Invalid("paired reference scope"))?;
                            let series = if frame.channel == ReferenceChannel::Twap {
                                &mut r.twap
                            } else {
                                &mut r.spot
                            };
                            series.extend(frame.points.iter().map(|p| (p.at_ms, p.price_micros)));
                            if series.len() > 3600 {
                                series.drain(..series.len().saturating_sub(3600));
                            }
                        }
                    }
                }
            }
            Input::StreamMarket {
                source,
                age_ms,
                event,
            } => {
                require(*source > 0, "paired reference is not book")?;
                let b = sources
                    .books
                    .get_mut(source.saturating_sub(1))
                    .ok_or(Error::Invalid("paired book source"))?;
                if b.link.online && event.generation() == b.link.generation && !b.fenced {
                    let received_ok = match event {
                        StreamEvent::Frame { received_ns, .. } => {
                            *received_ns > 0 && *received_ns / 1_000_000 <= self.now
                        }
                        _ => true,
                    };
                    let result = b.tracker.apply_with_facts(event);
                    let facts = result.as_ref().ok();
                    let valid = *age_ms <= 2000
                        && received_ok
                        && facts.is_some_and(|facts| {
                            facts.iter().all(|f| {
                                let at = match f {
                                    MarketFact::Snapshot { at, .. }
                                    | MarketFact::Changes { at, .. }
                                    | MarketFact::Tick { at, .. }
                                    | MarketFact::Trade { at, .. } => *at,
                                };
                                at <= self.now
                            })
                        });
                    if !valid {
                        b.fenced = true;
                        self.book_gap(&b.binding)?;
                    } else if let Ok(facts) = result {
                        if !b.tracker.ready() && !matches!(event, StreamEvent::Connected { .. }) {
                            b.fenced = true;
                            self.book_gap(&b.binding)?;
                        }
                        for fact in &facts {
                            if let MarketFact::Tick { pips, .. } = fact {
                                if self.venue(b.binding.market, b.binding.leg)?.tick_pips != *pips {
                                    self.book_gap(&b.binding)?;
                                    self.venue_mut(b.binding.market, b.binding.leg)?.tick_pips =
                                        *pips;
                                    b.fenced = true;
                                }
                            }
                        }
                        if !b.fenced {
                            // Complete-frame validation precedes timers or fills. Each trade
                            // sees only earlier updates in wire order, then one policy pass.
                            let binding = b.binding.clone();
                            let linked = sources.ready(binding.market, binding.leg);
                            for fact in facts {
                                self.market_fact(&binding, &fact, linked)?;
                            }
                        }
                    }
                }
            }
            Input::Control { uid, request } => {
                require(
                    request.validate() && request.session == sources.runtime.session,
                    "paired control/session",
                )?;
                require(*uid == sources.runtime.actor_uid, "paired control owner")?;
                require(
                    sources.requests.len() < 4096
                        && sources.requests.insert(request.request_id.clone()),
                    "paired control duplicate/capacity",
                )?;
                if let pm_ctl::Action::PairedConfigure { expected, document } = &request.action {
                    require(
                        sources.runtime.paused,
                        "paired parameters require operator pause",
                    )?;
                    let document = super::parameters::Document::parse(document.as_bytes())?;
                    self.configure(super::parameters::fingerprint(expected)?, &document)?;
                } else {
                    let (action, reason) = match &request.action {
                        pm_ctl::Action::Pause { reason } => {
                            (runtime::Action::Pause, reason.as_str())
                        }
                        pm_ctl::Action::Resume { approval } => {
                            require(
                                self.cycle.as_ref().is_none_or(|c| !c.halted),
                                "paired lifecycle halted",
                            )?;
                            (runtime::Action::Resume, approval.as_str())
                        }
                        pm_ctl::Action::Shutdown { reason } => {
                            (runtime::Action::Shutdown, reason.as_str())
                        }
                        pm_ctl::Action::CancelAll => {
                            (runtime::Action::Pause, "paired cancel all complete")
                        }
                        _ => return Err(Error::Invalid("paired automatic strategy control")),
                    };
                    sources.runtime = runtime::plan(
                        Some(&sources.runtime),
                        runtime::State {
                            action,
                            actor_uid: *uid,
                            request_id: request.request_id.clone(),
                            reason: reason.into(),
                            at: self.now,
                            ..sources.runtime.clone()
                        },
                    )?
                    .after;
                    self.paused = sources.runtime.paused;
                    if self.paused {
                        self.cancel_quotes(None)?;
                    }
                }
            }
            _ => return Err(Error::Invalid("paired source input")),
        }
        self.sources = Some(sources);
        Ok(())
    }
    fn market_fact(&mut self, b: &PairedBinding, fact: &MarketFact, linked: bool) -> Result<()> {
        match fact {
            MarketFact::Snapshot { at, bids, asks } => {
                let v = self.venue_mut(b.market, b.leg)?;
                v.depth
                    .snapshot(*at, bids, asks)
                    .map_err(|_| Error::Invalid("paired stream snapshot"))?;
                sim(v.matcher.observe(&v.depth))?;
            }
            MarketFact::Changes { at, updates } => {
                let v = self.venue_mut(b.market, b.leg)?;
                v.depth
                    .changes(*at, updates)
                    .map_err(|_| Error::Invalid("paired stream changes"))?;
                sim(v.matcher.observe(&v.depth))?;
            }
            MarketFact::Tick { pips, .. } => {
                if self.venue(b.market, b.leg)?.tick_pips != *pips {
                    self.book_gap(b)?;
                    self.venue_mut(b.market, b.leg)?.tick_pips = *pips;
                }
            }
            MarketFact::Trade {
                at,
                side,
                price,
                size: Some(size),
            } => {
                // Sources is temporarily removed to avoid aliasing; check its readiness
                // here explicitly before consulting the two local depths.
                if linked
                    && self.fresh(b.market)
                    && self.now.saturating_sub(*at) <= 2000
                    && self
                        .venue(b.market, b.leg)?
                        .depth
                        .timestamp_ms()
                        .is_some_and(|stamp| *at >= stamp)
                {
                    self.advance()?;
                    let fills = sim(self.venue_mut(b.market, b.leg)?.matcher.trade_at(
                        *side,
                        *price,
                        size.micros(),
                        *at,
                    ))?;
                    self.fills(b.market, b.leg, fills)?;
                    self.sync()?;
                }
            }
            MarketFact::Trade { size: None, .. } => {}
        }
        Ok(())
    }
}
