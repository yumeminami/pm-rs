//! Bounded source history and order routing metadata; no simulated funds or fills.
//! Pauses/gaps abandon unsigned work and request real cancellation without release.
//! R12: ingestion keeps the exhaustive input match and cleanup together; the
//! long function runs only on a fallible preview, never on a live writer or sender.
use crate::{
    model::Account,
    require,
    strategy_runtime::{
        config::{Config, Leg, Market, Symbol},
        Decisions, Spec,
    },
    Error, Result,
};
use pm_types::{DepthBook, InstrumentId, Price, Qty};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub sequence: u64,
    pub at_ms: u64,
    pub input: Input,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Bind {
        config: Config,
        namespace: [u8; 32],
    },
    Cycle {
        source: Box<super::cycle::Input>,
    },
    Clock,
    Pause,
    Resume,
    Restart,
    ReleaseCost {
        release: super::CostRelease,
    },
    Parameters {
        expected: [u8; 32],
        document: Box<crate::strategy_runtime::parameters::Document>,
        session: u64,
        uid: u32,
        request_id: String,
    },
    Stream {
        source: Box<super::streams::Input>,
    },
    Btc5Frames {
        frames: Vec<super::streams::Input>,
    },
    Reference {
        symbol: Symbol,
        twap: bool,
        points: Vec<(u64, i64)>,
    },
    ReferenceGap {
        symbol: Symbol,
    },
    Book {
        market: u64,
        leg: Leg,
        source_ms: u64,
        bids: Vec<(u32, i64)>,
        asks: Vec<(u32, i64)>,
    },
    BookGap {
        market: u64,
    },
}
#[derive(Clone, Default, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
pub(super) struct Reference {
    pub spot: Vec<(u64, i64)>,
    pub twap: Vec<(u64, i64)>,
}
#[derive(Clone, Default, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
pub(super) struct Book {
    pub at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_ms: Option<u64>,
    pub bids: Vec<(u32, i64)>,
    pub asks: Vec<(u32, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hedge_asks: Option<pm_feeds::AskHistory>,
}
impl Book {
    pub(super) fn observe_hedge_ask(&mut self, observed_ms: u64, received_ms: u64) {
        // Receipt of an older source event cannot renew its freshness lease.
        let freshness_ms = self
            .at
            .map_or(received_ms, |source_ms| source_ms.min(received_ms));
        let ask = self
            .asks
            .first()
            .map(|&(price_pips, size_micros)| pm_feeds::ObservedAsk {
                received_ms: freshness_ms,
                price_pips,
                size_micros,
            });
        self.hedge_asks
            .get_or_insert_with(Default::default)
            .record(observed_ms, ask);
    }
    pub(super) fn set(
        &mut self,
        now: u64,
        at: u64,
        bids: &[(u32, i64)],
        asks: &[(u32, i64)],
    ) -> Result<()> {
        require(
            at > 0
                && at <= now
                && self.at.is_none_or(|old| old <= at)
                && bids.len() <= 1024
                && asks.len() <= 1024,
            "automation book causality/bounds",
        )?;
        let levels = |rows: &[(u32, i64)]| -> Result<Vec<_>> {
            rows.iter()
                .map(|(p, q)| Ok((Price::new(*p), Qty::new(*q)?)))
                .collect()
        };
        let mut depth = DepthBook::default();
        depth
            .snapshot(at, &levels(bids)?, &levels(asks)?)
            .map_err(|_| Error::Invalid("automation invalid book"))?;
        self.project_depth(&depth);
        Ok(())
    }
    pub(super) fn set_validated_depth(&mut self, now: u64, depth: &DepthBook) -> Result<()> {
        // DepthBook only exposes checked snapshots and deltas. Retain the
        // owner's independent time check before publishing that view.
        let at = depth
            .timestamp_ms()
            .ok_or(Error::Invalid("automation snapshot timestamp"))?;
        require(
            at > 0 && at <= now && self.at.is_none_or(|old| old <= at),
            "automation book causality/bounds",
        )?;
        self.project_depth(depth);
        Ok(())
    }
    fn project_depth(&mut self, depth: &DepthBook) {
        self.at = depth.timestamp_ms();
        self.bids.clear();
        self.bids
            .extend(depth.bids().map(|(p, q)| (p.pips(), q.micros())));
        self.asks.clear();
        self.asks
            .extend(depth.asks().map(|(p, q)| (p.pips(), q.micros())));
    }
    pub fn policy(&self) -> pm_oms::strategy::Book {
        let bid = self.bids.last();
        let ask = self.asks.first();
        pm_oms::strategy::Book {
            bid_pips: bid.map(|v| v.0),
            ask_pips: ask.map(|v| v.0),
            bid_size_micros: bid.map(|v| v.1),
            ask_size_micros: ask.map(|v| v.1),
            depth_at_ms: self.at,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Planned {
    pub spec: Spec,
    pub cancel_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_at_plan: Option<[(i64, u64); 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opportunity_ms: Option<u64>,
}
#[derive(Clone, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
pub struct State {
    pub config: Config,
    pub namespace: [u8; 32],
    pub sequence: u64,
    pub now: u64,
    pub paused: bool,
    pub next_id: u64,
    pub decisions: Decisions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<super::streams::Sources>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle: Option<super::cycle::Cycle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<crate::strategy_runtime::parameters::Applied>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost_releases: Vec<super::CostRelease>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) budget_taken: BTreeSet<[u8; 32]>,
    pub(super) references: BTreeMap<Symbol, Reference>,
    pub(super) books: BTreeMap<u64, [Book; 2]>,
    pub(super) orders: BTreeMap<u64, Planned>,
    #[serde(skip)]
    pub(super) wvm_costs: BTreeMap<u64, super::wvm::CachedCost>,
}
impl State {
    pub(crate) fn wvm_target_active(&self, id: u64) -> bool {
        !self.paused
            && self
                .orders
                .get(&id)
                .is_some_and(|o| !o.cancel_requested && self.fresh(o.spec.market))
    }
    pub(crate) fn opportunity_ms(&self, id: u64) -> Option<u64> {
        self.orders.get(&id)?.opportunity_ms
    }
    pub(crate) fn planned_spec(&self, id: u64) -> Option<&Spec> {
        self.orders.get(&id).map(|order| &order.spec)
    }
    pub(super) fn native_btc5_cycle(&self) -> bool {
        self.cycle
            .as_ref()
            .is_some_and(|cycle| self.config.wvm_btc5() || cycle.policy.dual_mm_btc5.is_some())
    }

    pub(super) fn tracks_hedge_depth(&self) -> bool {
        self.cycle
            .as_ref()
            .and_then(|cycle| cycle.policy.dual_mm_btc5.as_ref())
            .is_some_and(|trial| trial.hedge_stability_depth_multiple.is_some())
    }
    pub(crate) fn planned_leg(&self, order: u64) -> Option<Leg> {
        self.orders.get(&order).map(|row| row.spec.leg)
    }
    pub(crate) fn remember_budget_take(
        &mut self,
        order: &crate::model::Order,
        metadata: Option<&serde_json::Value>,
    ) -> Result<()> {
        if order.input.buy_budget.is_none()
            || (order.executed().gross == 0 && order.executed().reversed == 0)
        {
            return Ok(());
        }
        let Some(metadata) = metadata else {
            return Ok(());
        };
        let plan: Planned = serde_json::from_value(metadata.clone())?;
        let instrument = self.market(plan.spec.market)?.token(plan.spec.leg)?;
        require(
            plan.spec.kind == crate::strategy_runtime::Kind::Fok
                && plan.spec.id == order.input.id
                && instrument == order.intent.instrument(),
            "historical budget strategy identity",
        )?;
        require(
            self.budget_taken.contains(&instrument.bytes()) || self.budget_taken.len() < 256,
            "historical budget strategy bound",
        )?;
        self.budget_taken.insert(instrument.bytes());
        Ok(())
    }
    pub(crate) fn history_metadata(&self, id: u64) -> Result<Option<serde_json::Value>> {
        self.orders
            .get(&id)
            .map(serde_json::to_value)
            .transpose()
            .map_err(Into::into)
    }
    pub(crate) fn retire_metadata(&mut self, id: u64) {
        self.orders.remove(&id);
    }
    pub(crate) fn retire_markets(&mut self, ids: &[u64], tokens: &[InstrumentId]) -> Result<()> {
        require(
            self.orders.values().all(|o| !ids.contains(&o.spec.market)),
            "market archive strategy order",
        )?;
        self.config.markets.retain(|m| !ids.contains(&m.id));
        self.books.retain(|id, _| !ids.contains(id));
        self.cycle
            .as_mut()
            .ok_or(Error::Invalid("market archive cycle"))?
            .markets
            .retain(|id, _| !ids.contains(id));
        self.cost_releases
            .retain(|r| !tokens.iter().any(|id| id.bytes() == r.instrument));
        self.budget_taken
            .retain(|r| !tokens.iter().any(|id| id.bytes() == *r));
        self.decisions
            .valuations
            .retain(|v| !ids.contains(&v.market));
        self.decisions.steps.retain(|v| !ids.contains(&v.market));
        Ok(())
    }
    pub fn view(&self) -> serde_json::Value {
        let mut view = serde_json::json!({"version":1,"sequence":self.sequence,"at_ms":self.now,"paused":self.paused,
            "next_id":self.next_id,"orders":self.orders.len(),"decisions":self.decisions,
            "policy":self.config.policy,"parameter_ref":self.parameter_ref()});
        if let (Some(parameters), Some(fields)) = (&self.parameters, view.as_object_mut()) {
            fields.insert("effective_parameters".into(), serde_json::json!(parameters));
        }
        if !self.cost_releases.is_empty() {
            if let Some(fields) = view.as_object_mut() {
                fields.insert(
                    "released_strategy_costs".into(),
                    serde_json::json!(self.cost_releases),
                );
            }
        }
        if !self.budget_taken.is_empty() {
            if let Some(fields) = view.as_object_mut() {
                fields.insert(
                    "budget_taken_instruments".into(),
                    serde_json::json!(self.budget_taken),
                );
            }
        }
        view
    }
    pub(crate) fn market(&self, id: u64) -> Result<&Market> {
        self.config
            .markets
            .iter()
            .find(|m| m.id == id)
            .ok_or(Error::Invalid("automation market"))
    }
    #[cfg(unix)]
    pub(crate) fn observed_book(&self, id: u64, leg: Leg) -> Option<pm_oms::strategy::Book> {
        self.book(id, leg).ok().map(Book::policy)
    }
    pub(super) fn book(&self, id: u64, leg: Leg) -> Result<&Book> {
        self.books
            .get(&id)
            .and_then(|books| books.get(index(leg)))
            .ok_or(Error::Invalid("automation book"))
    }
    pub(super) fn fresh(&self, market: u64) -> bool {
        self.market_data_hold(market).is_none()
    }

    pub(super) fn market_data_hold(&self, market: u64) -> Option<&'static str> {
        if self
            .cycle
            .as_ref()
            .is_some_and(|c| !c.ready(market, self.now))
        {
            return Some("cycle_not_ready");
        }
        if self.sources.as_ref().is_some_and(|s| !s.ready(market)) {
            return Some("feed_not_ready");
        }
        let timely = |at| at <= self.now && self.now.saturating_sub(at) <= 2000;
        for leg in [Leg::Up, Leg::Down] {
            let Ok(book) = self.book(market, leg) else {
                return Some("missing_depth");
            };
            let Some(at) = book.at else {
                return Some("missing_depth");
            };
            if book.bids.is_empty() || book.asks.is_empty() {
                return Some("missing_depth");
            }
            if !timely(at) || !book.received_ms.is_none_or(timely) {
                return Some("stale_depth");
            }
        }
        None
    }
}
pub(super) fn index(leg: Leg) -> usize {
    if leg == Leg::Up {
        0
    } else {
        1
    }
}
impl Account {
    pub(super) fn ingest_automation(&mut self, event: &Event) -> Result<()> {
        if let Input::Bind { config, namespace } = &event.input {
            config.check_automation()?;
            require(
                self.automation.is_none()
                    && self.execution.orders().is_empty()
                    && self.execution.book().is_empty()
                    && !config.markets.is_empty()
                    && !config.optimistic
                    && config.cash_micros == self.opening.cash
                    && *namespace != [0; 32]
                    && event.sequence == 1
                    && event.at_ms > 0,
                "automation enrollment boundary",
            )?;
            let tokens: BTreeSet<_> = config
                .markets
                .iter()
                .flat_map(|m| [m.token(Leg::Up), m.token(Leg::Down)])
                .collect::<Result<_>>()?;
            require(
                tokens == self.instrument_ids().collect(),
                "automation portfolio coverage",
            )?;
            for market in &config.markets {
                for leg in [Leg::Up, Leg::Down] {
                    require(
                        self.instrument(market.token(leg)?)?.tick.pips() == market.tick_pips,
                        "automation tick binding",
                    )?;
                }
            }
            self.automation = Some(State {
                config: config.clone(),
                namespace: *namespace,
                sequence: 0,
                now: 0,
                paused: true,
                next_id: 1,
                decisions: Decisions {
                    valuations: Vec::new(),
                    steps: Vec::new(),
                },
                sources: None,
                cycle: None,
                parameters: None,
                cost_releases: Vec::new(),
                budget_taken: BTreeSet::new(),
                references: [Symbol::Btc, Symbol::Eth]
                    .into_iter()
                    .map(|s| (s, Reference::default()))
                    .collect(),
                books: config
                    .markets
                    .iter()
                    .map(|m| (m.id, [Book::default(), Book::default()]))
                    .collect(),
                orders: BTreeMap::new(),
                wvm_costs: BTreeMap::new(),
            });
        }
        if let Input::Stream { source } = &event.input {
            if let super::streams::Input::Start { session, .. } = source.as_ref() {
                require(
                    self.runtime
                        .as_ref()
                        .is_some_and(|r| r.session == *session && r.paused),
                    "automation stream requires paused runtime session",
                )?;
            }
        }
        let state = self.automation_mut()?;
        require(
            state.sources.is_none()
                || !matches!(
                    event.input,
                    Input::Reference { .. }
                        | Input::ReferenceGap { .. }
                        | Input::Book { .. }
                        | Input::BookGap { .. }
                ),
            "stream-enrolled strategy requires recorded stream provenance",
        )?;
        require(
            state.sequence.checked_add(1) == Some(event.sequence) && event.at_ms >= state.now,
            "automation event order",
        )?;
        state.sequence = event.sequence;
        state.now = event.at_ms;
        match &event.input {
            Input::Bind { .. }
            | Input::Clock
            | Input::Cycle { .. }
            | Input::Parameters { .. }
            | Input::ReleaseCost { .. } => {}
            Input::Pause => state.paused = true,
            Input::Resume => state.paused = false,
            Input::Restart => {
                state.paused = true;
                if let Some(cycle) = &mut state.cycle {
                    cycle.restart();
                }
                if let Some(sources) = &mut state.sources {
                    sources.fence();
                }
                for r in state.references.values_mut() {
                    *r = Reference::default();
                }
                for books in state.books.values_mut() {
                    *books = [Book::default(), Book::default()];
                }
            }
            Input::Stream { source } => state.ingest_stream(source)?,
            Input::Btc5Frames { frames } => {
                let native_count = frames.iter().fold(0_usize, |total, frame| {
                    let count = match frame {
                        super::streams::Input::MarketPairChangeGroup { frames, .. } => frames.len(),
                        _ => 1,
                    };
                    total.saturating_add(count)
                });
                require(
                    state.native_btc5_cycle()
                        && (1..=33).contains(&frames.len())
                        && native_count <= 33
                        && frames.iter().all(|frame| {
                            matches!(
                                frame,
                                super::streams::Input::BinanceBtc { .. }
                                    | super::streams::Input::Market { .. }
                                    | super::streams::Input::WvmPairDepth { .. }
                                    | super::streams::Input::MarketPair { .. }
                                    | super::streams::Input::MarketPairRecoverable { .. }
                                    | super::streams::Input::MarketPairChangeGroup { .. }
                            )
                        }),
                    "BTC5 feed batch contents",
                )?;
                for frame in frames {
                    state.ingest_stream(frame)?;
                }
            }
            Input::Reference {
                symbol,
                twap,
                points,
            } => {
                require(
                    !points.is_empty()
                        && points.len() <= 3600
                        && points.iter().all(|(at, p)| {
                            *at > 0 && *at <= state.now && (1..=10_000_000_000_000).contains(p)
                        }),
                    "automation reference bound/causality",
                )?;
                let r = state
                    .references
                    .get_mut(symbol)
                    .ok_or(Error::Invalid("automation reference"))?;
                let series = if *twap { &mut r.twap } else { &mut r.spot };
                series.extend(points);
                if series.len() > 3600 {
                    series.drain(..series.len().saturating_sub(3600));
                }
            }
            Input::ReferenceGap { symbol } => {
                *state
                    .references
                    .get_mut(symbol)
                    .ok_or(Error::Invalid("automation reference"))? = Reference::default();
                for m in state.config.markets.iter().filter(|m| m.symbol == *symbol) {
                    *state
                        .books
                        .get_mut(&m.id)
                        .ok_or(Error::Invalid("automation book"))? =
                        [Book::default(), Book::default()];
                }
            }
            Input::Book {
                market,
                leg,
                source_ms,
                bids,
                asks,
            } => {
                let track_hedge = state.tracks_hedge_depth();
                let book = state
                    .books
                    .get_mut(market)
                    .and_then(|b| b.get_mut(index(*leg)))
                    .ok_or(Error::Invalid("automation book"))?;
                book.set(state.now, *source_ms, bids, asks)?;
                if track_hedge {
                    book.observe_hedge_ask(state.now, *source_ms);
                }
            }
            Input::BookGap { market } => {
                *state
                    .books
                    .get_mut(market)
                    .ok_or(Error::Invalid("automation book"))? = [Book::default(), Book::default()];
            }
        }
        if let Input::Cycle { source } = &event.input {
            self.ingest_cycle(source)?;
        }
        if let Input::ReleaseCost { release } = &event.input {
            self.release_automation_cost(release)?;
        }
        if let Input::Parameters {
            expected,
            document,
            session,
            request_id,
            ..
        } = &event.input
        {
            self.configure_automation(*expected, document, *session, request_id)?;
        }
        // Local reservations can be abandoned. Real cancellations only queue work;
        // elapsed time is never treated as exchange cancellation evidence.
        let state = self.automation_state()?;
        let ids: Vec<_> = state
            .orders
            .iter()
            .filter_map(|(id, o)| {
                let usable = !state.paused
                    && state.fresh(o.spec.market)
                    && state
                        .market(o.spec.market)
                        .is_ok_and(|m| m.quoting(state.now));
                (!usable).then_some(*id)
            })
            .collect();
        for id in ids {
            self.cancel_automation_order(id)?;
        }
        Ok(())
    }
}
