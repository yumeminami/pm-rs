//! Durable source fences; workers never own funds, policy or send authority.
//! Trackers validate complete frames before projecting depth/reference samples.
use super::signals::{Book, Reference, State};
use crate::{
    require,
    strategy_runtime::{
        config::Leg,
        source_binding::{symbol, Bindings, Link, PairedBinding},
    },
    Error, Result,
};
use pm_feeds::{
    BookTracker, MarketFact, ReferenceChannel, ReferenceFact, ReferenceTracker, StreamEvent,
};
use serde::{Deserialize, Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Start {
        session: u64,
        bindings: Bindings,
    },
    Books {
        books: Vec<PairedBinding>,
    },
    Links {
        links: Vec<Link>,
    },
    Reference {
        generation: u64,
        sequence: u64,
        received_ns: u64,
        age_ms: u64,
        fact: ReferenceFact,
    },
    BinanceBtc {
        generation: u64,
        received_ms: u64,
        spot: Vec<(u64, i64)>,
        twap: Vec<(u64, i64)>,
    },
    Market {
        source: usize,
        age_ms: u64,
        event: StreamEvent,
    },
}
#[derive(Clone)]
pub struct SourceBook {
    pub binding: PairedBinding,
    pub tracker: BookTracker,
    pub link: Link,
    pub fenced: bool,
}
#[derive(Clone)]
pub struct Sources {
    pub session: u64,
    pub bindings: Bindings,
    pub reference: ReferenceTracker,
    pub reference_link: Link,
    pub reference_sequence: u64,
    pub reference_fenced: bool,
    pub books: Vec<SourceBook>,
}
impl Serialize for Sources {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.view()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}
impl Sources {
    fn binance_btc(&self) -> bool {
        self.bindings.reference_provider
            == crate::strategy_runtime::source_binding::binance_btc_provider()
    }

    fn reference_ready(&self) -> bool {
        if self.binance_btc() {
            self.reference_sequence > 0
        } else {
            self.reference.ready()
        }
    }
    fn new(session: u64, bindings: Bindings) -> Result<Self> {
        let reference = ReferenceTracker::new(&bindings.symbols)
            .map_err(|_| Error::Invalid("automation reference symbols"))?;
        let books = bindings
            .books
            .iter()
            .map(|b| {
                Ok(SourceBook {
                    binding: b.clone(),
                    tracker: BookTracker::new(b.book.clone())?,
                    link: Link::default(),
                    fenced: true,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            session,
            bindings,
            reference,
            reference_link: Link::default(),
            reference_sequence: 0,
            reference_fenced: true,
            books,
        })
    }
    pub fn ready(&self, market: u64) -> bool {
        self.reference_link.online
            && !self.reference_fenced
            && self.reference_ready()
            && [Leg::Up, Leg::Down].iter().all(|leg| {
                self.books.iter().any(|b| {
                    b.binding.market == market
                        && b.binding.leg == *leg
                        && b.link.online
                        && !b.fenced
                        && b.tracker.generation() == b.link.generation
                        && b.tracker.ready()
                })
            })
    }
    pub fn link(&self, source: usize) -> Result<&Link> {
        if source == 0 {
            Ok(&self.reference_link)
        } else {
            Ok(&self
                .books
                .get(source.saturating_sub(1))
                .ok_or(Error::Invalid("automation source index"))?
                .link)
        }
    }
    pub fn view(&self) -> Result<serde_json::Value> {
        let books = self.books.iter().map(|b| Ok(serde_json::json!({
            "binding":b.binding,"link":b.link,"fenced":b.fenced,
            "book":b.tracker.summary()?,"state_sha256":hex::encode(b.tracker.state_digest()?)
        }))).collect::<Result<Vec<_>>>()?;
        let mut view = serde_json::json!({"session":self.session,"bindings":self.bindings,
            "reference_link":self.reference_link,"reference_sequence":self.reference_sequence,
            "reference_fenced":self.reference_fenced,"reference_ready":self.reference_ready(),
            "reference_state":hex::encode(self.reference.state_bytes().map_err(|_|Error::Invalid("automation reference state"))?)});
        view.as_object_mut()
            .ok_or(Error::Invalid("automation source summary object"))?
            .insert("books".into(), serde_json::Value::Array(books));
        Ok(view)
    }
    pub(super) fn fence(&mut self) {
        self.reference_link.online = false;
        self.reference_fenced = true;
        for b in &mut self.books {
            b.link.online = false;
            b.fenced = true;
        }
    }
}
impl State {
    fn clear_reference(&mut self) {
        for r in self.references.values_mut() {
            *r = Reference::default();
        }
        for b in self.books.values_mut() {
            *b = [Book::default(), Book::default()];
        }
    }
    fn clear_market(&mut self, market: u64) -> Result<()> {
        *self
            .books
            .get_mut(&market)
            .ok_or(Error::Invalid("automation stream market"))? =
            [Book::default(), Book::default()];
        Ok(())
    }
    pub(super) fn ingest_stream(&mut self, input: &Input) -> Result<()> {
        if let Input::Start { session, bindings } = input {
            bindings.check_mode(&self.config, self.cycle.is_some())?;
            if let Some(cycle) = &self.cycle {
                require(
                    (cycle.policy.dual_mm_btc5.is_some())
                        == (bindings.reference_provider
                            == crate::strategy_runtime::source_binding::binance_btc_provider()),
                    "BTC5 reference provider binding",
                )?;
                require(
                    bindings.books == self.cycle_books()?
                        && bindings
                            .books
                            .iter()
                            .all(|b| b.book.provider == cycle.policy.book_provider)
                        && bindings
                            .symbols
                            .iter()
                            .map(|s| symbol(*s))
                            .collect::<Vec<_>>()
                            == cycle.policy.symbols,
                    "automation cycle stream coverage",
                )?;
            } else {
                require(
                    bindings.books.len() == self.config.markets.len().saturating_mul(2),
                    "automation stream coverage",
                )?;
            }
            require(
                self.sources.as_ref().is_none_or(|old| {
                    *session > old.session
                        && old.bindings.reference_provider == bindings.reference_provider
                        && old.bindings.symbols == bindings.symbols
                        && (self.cycle.is_some() || old.bindings.books == bindings.books)
                }),
                "automation stream binding/session",
            )?;
            self.paused = true;
            self.clear_reference();
            self.sources = Some(Sources::new(*session, bindings.clone())?);
            return Ok(());
        }
        let mut sources = self
            .sources
            .take()
            .ok_or(Error::Invalid("automation stream not started"))?;
        match input {
            Input::Books { books } => {
                require(
                    self.cycle.is_some() && *books == self.cycle_books()?,
                    "automation cycle book coverage",
                )?;
                let mut bindings = sources.bindings.clone();
                bindings.books = books.clone();
                bindings.check_mode(&self.config, true)?;
                let mut next = Vec::new();
                for binding in books {
                    if let Some(old) = sources.books.iter().find(|b| b.binding == *binding) {
                        next.push(old.clone());
                    } else {
                        self.clear_market(binding.market)?;
                        next.push(SourceBook {
                            binding: binding.clone(),
                            tracker: BookTracker::new(binding.book.clone())?,
                            link: Link::default(),
                            fenced: true,
                        });
                    }
                }
                for old in &sources.books {
                    if !books.contains(&old.binding) {
                        self.clear_market(old.binding.market)?;
                    }
                }
                sources.bindings = bindings;
                sources.books = next;
            }
            Input::Links { links } => {
                require(
                    links.len() == sources.books.len().saturating_add(1),
                    "automation link coverage",
                )?;
                for (source, link) in links.iter().enumerate() {
                    self.stream_link(&mut sources, source, link)?;
                }
            }
            Input::Reference {
                generation,
                sequence,
                received_ns,
                age_ms,
                fact,
            } => {
                require(!sources.binance_btc(), "wrong reference protocol for BTC5")?;
                if sources.reference_link.online
                    && *generation == sources.reference_link.generation
                    && !sources.reference_fenced
                {
                    if *age_ms > 2000
                        || !self.received_fresh(*received_ns)
                        || Some(*sequence) != sources.reference_sequence.checked_add(1)
                        || sources
                            .reference
                            .apply(fact, *received_ns / 1_000_000)
                            .is_err()
                    {
                        sources.reference_fenced = true;
                        self.clear_reference();
                    } else {
                        sources.reference_sequence = *sequence;
                        if let ReferenceFact::Data { frame } = fact {
                            let r = self
                                .references
                                .get_mut(&symbol(frame.symbol))
                                .ok_or(Error::Invalid("automation reference scope"))?;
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
            Input::BinanceBtc {
                generation,
                received_ms,
                spot,
                twap,
            } => {
                require(sources.binance_btc(), "Binance reference is not enrolled")?;
                let valid = |points: &[(u64, i64)]| {
                    (1..=420).contains(&points.len())
                        && points.iter().all(|(ts, price)| {
                            *ts > 0
                                && *ts <= *received_ms
                                && (1..=10_000_000_000_000).contains(price)
                        })
                        && points
                            .windows(2)
                            .all(|pair| matches!(pair, [a, b] if a.0 < b.0))
                };
                require(
                    *received_ms > sources.reference_sequence
                        && *received_ms <= self.now
                        && valid(spot)
                        && valid(twap),
                    "BTC5 Binance snapshot bounds",
                )?;
                if sources.reference_link.online && sources.reference_link.generation == *generation
                {
                    sources.reference_sequence = *received_ms;
                    sources.reference_fenced = self.now.saturating_sub(*received_ms) > 2000
                        || spot
                            .last()
                            .is_none_or(|p| self.now.saturating_sub(p.0) > 2500);
                    let series = self
                        .references
                        .get_mut(&super::super::strategy_runtime::config::Symbol::Btc)
                        .ok_or(Error::Invalid("BTC5 reference series"))?;
                    if sources.reference_fenced {
                        *series = Reference::default();
                    } else {
                        series.spot = spot.clone();
                        series.twap = twap.clone();
                    }
                }
            }
            Input::Market {
                source,
                age_ms,
                event,
            } => self.stream_market(&mut sources, *source, *age_ms, event)?,
            Input::Start { .. } => return Err(Error::Invalid("automation stream start branch")),
        }
        self.sources = Some(sources);
        Ok(())
    }
    fn received_fresh(&self, received_ns: u64) -> bool {
        received_ns > 0
            && received_ns / 1_000_000 <= self.now
            && self.now.saturating_sub(received_ns / 1_000_000) <= 2000
    }
    fn stream_link(&mut self, sources: &mut Sources, source: usize, link: &Link) -> Result<()> {
        let old = sources.link(source)?;
        require(
            link.generation >= old.generation
                && (!link.online || link.generation > 0)
                && link.fault.as_ref().is_none_or(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                }),
            "automation link fields",
        )?;
        let changed = link.generation != old.generation;
        if source == 0 {
            if changed {
                sources.reference = ReferenceTracker::new(&sources.bindings.symbols)
                    .map_err(|_| Error::Invalid("automation reference symbols"))?;
                sources.reference_sequence = 0;
            }
            if changed || !link.online {
                self.clear_reference();
                sources.reference_fenced = true;
            }
            if link.online && sources.reference_sequence == 0 {
                sources.reference_fenced = false;
            }
            sources.reference_link = link.clone();
        } else {
            let b = sources
                .books
                .get_mut(source.saturating_sub(1))
                .ok_or(Error::Invalid("automation book index"))?;
            if changed || !link.online {
                self.clear_market(b.binding.market)?;
                b.fenced = true;
            }
            if link.online && b.tracker.generation() < link.generation {
                b.fenced = false;
            }
            b.link = link.clone();
        }
        Ok(())
    }
    fn stream_market(
        &mut self,
        sources: &mut Sources,
        source: usize,
        age_ms: u64,
        event: &StreamEvent,
    ) -> Result<()> {
        require(source > 0, "automation reference is not book")?;
        let b = sources
            .books
            .get_mut(source.saturating_sub(1))
            .ok_or(Error::Invalid("automation book index"))?;
        if !b.link.online || event.generation() != b.link.generation || b.fenced {
            return Ok(());
        }
        let received_ok = match event {
            StreamEvent::Frame { received_ns, .. } => self.received_fresh(*received_ns),
            _ => true,
        };
        let facts = b.tracker.apply_with_facts(event);
        let valid = age_ms <= 2000
            && received_ok
            && facts.as_ref().is_ok_and(|facts| {
                facts.iter().all(|fact| {
                    let at = match fact {
                        MarketFact::Snapshot { at, .. }
                        | MarketFact::Changes { at, .. }
                        | MarketFact::Trade { at, .. }
                        | MarketFact::Tick { at, .. } => *at,
                    };
                    at <= self.now
                })
            });
        let tick_ok = b.tracker.summary()?.tick_pips.is_none_or(|p| {
            self.market(b.binding.market)
                .is_ok_and(|m| m.tick_pips == p)
        });
        if !valid
            || !tick_ok
            || (!b.tracker.ready() && !matches!(event, StreamEvent::Connected { .. }))
        {
            b.fenced = true;
            self.clear_market(b.binding.market)?;
        } else if let Ok(facts) = facts {
            if facts
                .iter()
                .any(|f| matches!(f, MarketFact::Snapshot { .. } | MarketFact::Changes { .. }))
            {
                let depth = b.tracker.depth();
                let book = self
                    .books
                    .get_mut(&b.binding.market)
                    .and_then(|v| v.get_mut(super::signals::index(b.binding.leg)))
                    .ok_or(Error::Invalid("automation book projection"))?;
                book.set(
                    self.now,
                    depth
                        .timestamp_ms()
                        .ok_or(Error::Invalid("automation snapshot timestamp"))?,
                    &depth
                        .bids()
                        .map(|(p, q)| (p.pips(), q.micros()))
                        .collect::<Vec<_>>(),
                    &depth
                        .asks()
                        .map(|(p, q)| (p.pips(), q.micros()))
                        .collect::<Vec<_>>(),
                )?;
                if sources.bindings.reference_provider
                    == crate::strategy_runtime::source_binding::binance_btc_provider()
                {
                    if let StreamEvent::Frame { received_ns, .. } = event {
                        book.received_ms = Some(received_ns / 1_000_000);
                    }
                }
            }
        }
        Ok(())
    }
}
