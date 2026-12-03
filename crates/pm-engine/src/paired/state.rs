//! One shared cash owner, bounded histories and execution identities across markets.
//! Plan on a clone: bad inputs cannot leave partially applied book or ledger state.
use super::{
    add,
    config::{Config, Leg, Market, Symbol},
    minus, plus, sim,
};
use crate::{require, Error, Result};
use pm_ledger::{Evidence, Execution, ExecutionKey, Settlement};
use pm_oms::{
    sim::{Matcher, Model},
    strategy as s,
};
use pm_types::{DepthBook, IntentId, Micros, Price, Qty, Side};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ORDER_LIMIT: usize = 512;
pub const EXECUTION_LIMIT: usize = 4096;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub sequence: u64,
    pub at_ms: u64,
    pub input: Input,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Parameters {
        expected: [u8; 32],
        document: super::parameters::Document,
    },
    CycleStart {
        policy: super::cycle::Policy,
    },
    CycleReply {
        reply: pm_feeds::LifecycleReply,
        received_ms: u64,
        age_ms: u64,
    },
    StreamBooks {
        books: Vec<super::sources::PairedBinding>,
    },
    StreamLinks {
        links: Vec<super::sources::Link>,
    },
    StreamStart {
        uid: u32,
        bindings: super::sources::Bindings,
    },
    StreamLink {
        source: usize,
        generation: u64,
        online: bool,
        fault: Option<String>,
    },
    StreamMarket {
        source: usize,
        age_ms: u64,
        event: pm_feeds::StreamEvent,
    },
    StreamReference {
        generation: u64,
        sequence: u64,
        received_ns: u64,
        age_ms: u64,
        fact: pm_feeds::ReferenceFact,
    },
    Control {
        uid: u32,
        request: pm_ctl::Request,
    },
    Clock,
    Pause,
    Resume,
    Restart,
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
    Trade {
        market: u64,
        leg: Leg,
        source_ms: u64,
        sell_aggressor: bool,
        price_pips: u32,
        qty_micros: i64,
    },
    Finality {
        execution: u64,
        reversed: bool,
    },
}
#[derive(Clone, Default, Serialize)]
pub struct Reference {
    pub spot: Vec<(u64, i64)>,
    pub twap: Vec<(u64, i64)>,
}
#[derive(Clone)]
pub struct Venue {
    pub depth: DepthBook,
    pub matcher: Matcher,
    pub taken: bool,
    pub tick_pips: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Waiting,
    Live,
    Finished,
    Rejected,
}
pub type Order = crate::account::Record<OrderData>;

#[derive(Clone)]
pub struct OrderData {
    pub spec: Spec,
    pub cancel_at: Option<u64>,
    pub reason: String,
}
impl crate::account::Context for OrderData {}
// Read immutable intent terms, never the current parameter document: closed
// orders can outlive a profile change. Absent for legacy share-order hashes.
#[derive(Serialize)]
struct BudgetProgress {
    cash_micros: i64,
    minimum_shares_micros: i64,
    tick_pips: u32,
    actual_shares_micros: i64,
    gross_spent_micros: i64,
    cash_fees_micros: i64,
}
impl Order {
    pub fn phase(&self) -> Phase {
        if self.core().state() == pm_oms::OrderState::Rejected {
            Phase::Rejected
        } else if self.core().terminal() {
            Phase::Finished
        } else if self.core().waiting() {
            Phase::Waiting
        } else {
            Phase::Live
        }
    }
    pub fn remaining(&self) -> i64 {
        self.spec
            .qty_micros
            .saturating_sub(self.core().risk().totals().gross)
            .max(0)
    }
    pub fn held(&self) -> Result<i64> {
        match self.core().risk().hold(pm_risk::Discovery::default())? {
            pm_risk::Hold::Cash(n) => Ok(n.micros()),
            _ => Err(Error::Invalid("paired cash order")),
        }
    }
}
impl Serialize for Order {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let spent = self
            .core()
            .risk()
            .spent()
            .map_err(|_| serde::ser::Error::custom("paired spent overflow"))?
            .micros();
        let risk = self.core().risk();
        let budget = risk.intent().budget().map(|b| BudgetProgress {
            cash_micros: b.cash().micros(),
            minimum_shares_micros: b.minimum_shares().micros(),
            tick_pips: b.tick().pips(),
            actual_shares_micros: risk.totals().gross,
            gross_spent_micros: risk.totals().gross_cash.unwrap_or(0),
            cash_fees_micros: risk.totals().cash_fees,
        });
        let mut row = serializer.serialize_struct("Order", if budget.is_some() { 8 } else { 7 })?;
        row.serialize_field("spec", &self.spec)?;
        row.serialize_field("phase", &self.phase())?;
        row.serialize_field("remaining", &self.remaining())?;
        row.serialize_field("cancel_at", &self.cancel_at)?;
        row.serialize_field(
            "cash_cap",
            &self.core().risk().ceiling().map_or(0, |n| n.micros()),
        )?;
        row.serialize_field("spent", &spent)?;
        row.serialize_field("reason", &self.reason)?;
        if let Some(budget) = budget {
            row.serialize_field("budget", &budget)?;
        }
        row.end()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finality {
    Provisional,
    Final,
    Reversed,
}
impl Finality {
    pub fn from_change(change: pm_ledger::ExecutionChange) -> Result<Self> {
        match change.state() {
            Some(Settlement::Provisional) => Ok(Self::Provisional),
            Some(Settlement::Final) => Ok(Self::Final),
            Some(Settlement::Reversed) => Ok(Self::Reversed),
            None => Err(Error::Invalid("missing paired execution state")),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub id: u64,
    pub order: u64,
    pub market: u64,
    pub leg: Leg,
    pub price_pips: u32,
    pub shares: i64,
    pub cash: i64,
    pub fee: i64,
    pub maker: bool,
    pub at_ms: u64,
    pub status: Finality,
}
impl Row {
    pub(super) fn key(&self) -> Result<ExecutionKey> {
        Ok(ExecutionKey::new(
            IntentId::new(self.order)?,
            format!("paired:{}", self.id).as_bytes(),
        )?)
    }
    pub(super) fn execution(&self) -> Result<Execution> {
        Ok(Execution::new(
            Side::Buy,
            Micros::new(self.cash),
            Qty::new(self.shares)?,
            Micros::new(self.fee),
            Micros::new(0),
        )?)
    }
}
#[derive(Clone)]
pub struct State {
    pub history: Option<super::archive::History>,
    pub cycle: Option<super::cycle::Cycle>,
    pub sources: Option<super::sources::Sources>,
    pub config: Config,
    pub parameters: Option<super::parameters::Applied>,
    pub now: u64,
    pub sequence: u64,
    pub paused: bool,
    pub next_id: u64,
    pub retention: Option<super::retention::Retention>,
    pub execution: crate::account::ExecutionAccount<OrderData>,
    pub references: BTreeMap<Symbol, Reference>,
    pub venues: BTreeMap<(u64, bool), Venue>,
    pub rows: Vec<Row>,
    pub(super) quote_values: crate::strategy_runtime::QuoteValues,
    pub valuations: Vec<super::decisions::Valuation>,
}
pub fn key(market: u64, leg: Leg) -> (u64, bool) {
    (market, leg == Leg::Up)
}
pub use crate::strategy_runtime::{cost, fee_unit, Kind, Spec};
impl State {
    pub fn new(config: Config) -> Result<Self> {
        config.check()?;
        let mut opening = Vec::new();
        let mut venues = BTreeMap::new();
        let mut references = BTreeMap::new();
        for m in &config.markets {
            references
                .entry(m.symbol)
                .or_insert_with(Reference::default);
            for leg in [Leg::Up, Leg::Down] {
                opening.push((m.token(leg)?, Micros::new(0)));
                venues.insert(
                    key(m.id, leg),
                    Venue {
                        depth: DepthBook::default(),
                        matcher: Matcher::new(if config.optimistic {
                            Model::Optimistic
                        } else {
                            Model::Conservative
                        }),
                        taken: false,
                        tick_pips: m.tick_pips,
                    },
                );
            }
        }
        Ok(Self {
            history: None,
            cycle: None,
            sources: None,
            execution: crate::account::ExecutionAccount::new(
                Micros::new(config.cash_micros),
                &opening,
                256,
                EXECUTION_LIMIT,
                Some(ORDER_LIMIT),
            )?,
            config,
            parameters: None,
            now: 0,
            sequence: 0,
            paused: true,
            next_id: 1,
            retention: None,
            references,
            venues,
            rows: Vec::new(),
            quote_values: Default::default(),
            valuations: Vec::new(),
        })
    }
    pub fn market(&self, id: u64) -> Result<&Market> {
        self.config
            .markets
            .iter()
            .find(|m| m.id == id)
            .ok_or(Error::Invalid("paired unknown market"))
    }
    pub fn venue(&self, market: u64, leg: Leg) -> Result<&Venue> {
        self.venues
            .get(&key(market, leg))
            .ok_or(Error::Invalid("paired unknown outcome"))
    }
    pub(super) fn venue_mut(&mut self, market: u64, leg: Leg) -> Result<&mut Venue> {
        self.venues
            .get_mut(&key(market, leg))
            .ok_or(Error::Invalid("paired unknown outcome"))
    }
    pub fn fresh(&self, market: u64) -> bool {
        if self
            .cycle
            .as_ref()
            .is_some_and(|c| !c.ready(market, self.now))
        {
            return false;
        }
        [Leg::Up, Leg::Down].iter().all(|leg| {
            self.sources.as_ref().is_none_or(|s| s.ready(market, *leg))
                && self.venue(market, *leg).is_ok_and(|v| {
                    v.matcher.ready()
                        && v.depth
                            .timestamp_ms()
                            .is_some_and(|at| at <= self.now && self.now.saturating_sub(at) <= 2000)
                        && v.depth.best_bid().is_some()
                        && v.depth.best_ask().is_some()
                })
        })
    }
    pub fn book(&self, market: u64, leg: Leg) -> Result<s::Book> {
        let d = &self.venue(market, leg)?.depth;
        Ok(s::Book {
            bid_pips: d.best_bid().map(|v| v.0.pips()),
            ask_pips: d.best_ask().map(|v| v.0.pips()),
            bid_size_micros: d.best_bid().map(|v| v.1.micros()),
            ask_size_micros: d.best_ask().map(|v| v.1.micros()),
            depth_at_ms: d.timestamp_ms(),
        })
    }
    pub fn unit(&self, spec: &Spec) -> Result<i64> {
        plus(
            i64::from(spec.price_pips)
                .checked_mul(100_000_000)
                .ok_or(Error::Invalid("paired unit overflow"))?,
            if spec.kind == Kind::Maker {
                0
            } else {
                fee_unit(
                    self.params_for_market(spec.market)?.fee_rate_ppt,
                    spec.price_pips,
                )?
            },
        )
    }
    pub fn holds(&self) -> Result<i64> {
        self.execution.held_cash()
    }
    pub fn free_cash(&self) -> Result<i64> {
        self.execution.free_cash()
    }
    /// Executable cash and cost budgets include rounding cushions on every hold.
    /// Source policy room alone does not account for per-fill integer rounding.
    pub fn execution_budget(&self, market: u64) -> Result<i64> {
        let params = self.params_for_market(market)?;
        let positions = self.positions()?;
        let local = positions
            .iter()
            .find(|p| p.market == market)
            .ok_or(Error::Invalid("paired budget market"))?;
        let total = positions
            .iter()
            .try_fold(0, |sum, p| plus(sum, p.cost_micros))?;
        let local_holds = self
            .execution
            .orders()
            .values()
            .filter(|o| o.active() && o.spec.market == market)
            .try_fold(0, |sum, o| plus(sum, o.held()?))?;
        Ok(self
            .free_cash()?
            .min(minus(
                params.market_cost_micros,
                plus(local.cost_micros, local_holds)?,
            )?)
            .min(minus(
                params.total_cost_micros,
                plus(total, self.holds()?)?,
            )?))
    }
    pub fn positions(&self) -> Result<Vec<s::Position>> {
        self.config
            .markets
            .iter()
            .map(|m| {
                let cost = self
                    .rows
                    .iter()
                    .filter(|r| r.market == m.id && r.status != Finality::Reversed)
                    .try_fold(0, |total, r| plus(total, plus(r.cash, r.fee)?))?;
                Ok(s::Position {
                    market: m.id,
                    up_micros: self
                        .execution
                        .book()
                        .ledger(m.token(Leg::Up)?)?
                        .inventory()?
                        .micros(),
                    down_micros: self
                        .execution
                        .book()
                        .ledger(m.token(Leg::Down)?)?
                        .inventory()?
                        .micros(),
                    cost_micros: if self.cycle.as_ref().is_some_and(|c| c.settled(m.id)) {
                        0
                    } else {
                        cost
                    },
                })
            })
            .collect()
    }
    pub fn reservations(&self) -> Result<Vec<s::Reservation>> {
        self.execution
            .orders()
            .values()
            .filter(|o| o.active())
            .map(|o| {
                Ok(s::Reservation {
                    id: o.spec.id,
                    market: o.spec.market,
                    outcome: o.spec.leg.outcome(),
                    remaining_micros: o.remaining(),
                    unit_cost_ppt: self.unit(&o.spec)?,
                    cancel_ready_ms: o.cancel_at,
                })
            })
            .collect()
    }
    pub fn active_id(&self, market: u64, leg: Leg, kind: Kind) -> Option<u64> {
        self.execution
            .orders()
            .values()
            .find(|o| {
                o.spec.market == market
                    && o.spec.leg == leg
                    && o.spec.kind == kind
                    && o.active()
                    && o.cancel_at.is_none()
            })
            .map(|o| o.spec.id)
    }
    pub fn finish(&mut self, id: u64, reason: &str) -> Result<()> {
        if self.retired(id) {
            return Ok(());
        }
        let order = self
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("paired missing order"))?
            .clone();
        if !order.active() {
            self.execution
                .order_mut(&id)
                .ok_or(Error::Invalid("paired missing order"))?
                .cancel_confirmed()?;
            return Ok(());
        }
        let venue = self.venue_mut(order.spec.market, order.spec.leg)?;
        let intent_id = IntentId::new(id)?;
        if venue.matcher.order(intent_id).is_some() {
            sim(venue.matcher.cancel(intent_id))?;
        }
        let order = self
            .execution
            .order_mut(&id)
            .ok_or(Error::Invalid("paired missing order"))?;
        order.cancel_confirmed()?;
        order.reason = reason.into();
        Ok(())
    }
    pub(super) fn gap(&mut self, market: u64) -> Result<()> {
        self.market(market)?;
        self.quote_values.fence(Some(market));
        let ids: Vec<_> = self
            .execution
            .orders()
            .values()
            .filter(|o| o.spec.market == market && o.active())
            .map(|o| o.spec.id)
            .collect();
        for id in ids {
            self.finish(id, "coverage_gap")?;
        }
        for leg in [Leg::Up, Leg::Down] {
            let v = self.venue_mut(market, leg)?;
            v.depth = DepthBook::default();
            v.matcher.gap();
        }
        Ok(())
    }
    #[cfg(test)]
    pub fn ingest(&mut self, event: &Event) -> Result<()> {
        self.ingest_with_history(event, &super::archive::Historical::default())
    }
    pub(super) fn ingest_with_history(
        &mut self,
        event: &Event,
        historical: &super::archive::Historical,
    ) -> Result<()> {
        historical.check(self, event)?;
        require(
            event.sequence == add(self.sequence, 1)?
                && event.at_ms >= self.now
                && event.at_ms >= 1000,
            "paired event order/time",
        )?;
        self.now = event.at_ms;
        self.sequence = event.sequence;
        if matches!(
            event.input,
            Input::CycleStart { .. } | Input::CycleReply { .. }
        ) {
            self.ingest_cycle(&event.input, historical)?;
            return self.advance();
        }
        if matches!(
            event.input,
            Input::StreamBooks { .. }
                | Input::StreamLinks { .. }
                | Input::StreamStart { .. }
                | Input::StreamLink { .. }
                | Input::StreamMarket { .. }
                | Input::StreamReference { .. }
                | Input::Control { .. }
        ) {
            self.ingest_source(&event.input)?;
            return self.advance();
        }
        require(
            self.sources.is_none() || matches!(event.input, Input::Clock | Input::Finality { .. }),
            "paired normalized input after streaming session",
        )?;
        match &event.input {
            Input::CycleStart { .. }
            | Input::CycleReply { .. }
            | Input::StreamBooks { .. }
            | Input::StreamLinks { .. }
            | Input::StreamStart { .. }
            | Input::StreamLink { .. }
            | Input::StreamMarket { .. }
            | Input::StreamReference { .. }
            | Input::Control { .. } => return Err(Error::Invalid("paired stream input branch")),
            Input::Parameters { expected, document } => self.configure(*expected, document)?,
            Input::Clock | Input::Trade { .. } => {}
            Input::Pause | Input::Restart => {
                self.quote_values.fence(None);
                self.paused = true;
                for id in self.execution.orders().keys().copied().collect::<Vec<_>>() {
                    self.finish(id, "paused")?;
                }
                if event.input == Input::Restart {
                    for r in self.references.values_mut() {
                        *r = Reference::default();
                    }
                    for m in self.config.markets.clone() {
                        self.gap(m.id)?;
                    }
                }
            }
            Input::Resume => self.paused = false,
            Input::Reference {
                symbol,
                twap,
                points,
            } => {
                require(
                    !points.is_empty()
                        && points.len() <= 3600
                        && points.iter().all(|(at, p)| {
                            *at > 0 && *at <= self.now && (1..=10_000_000_000_000).contains(p)
                        }),
                    "paired reference bound/causality",
                )?;
                let r = self
                    .references
                    .get_mut(symbol)
                    .ok_or(Error::Invalid("paired unknown reference"))?;
                let series = if *twap { &mut r.twap } else { &mut r.spot };
                series.extend(points);
                if series.len() > 3600 {
                    series.drain(..series.len().saturating_sub(3600));
                }
            }
            Input::ReferenceGap { symbol } => {
                *self
                    .references
                    .get_mut(symbol)
                    .ok_or(Error::Invalid("paired unknown reference"))? = Reference::default();
                for m in self
                    .config
                    .markets
                    .clone()
                    .iter()
                    .filter(|m| m.symbol == *symbol)
                {
                    self.gap(m.id)?;
                }
            }
            Input::Book {
                market,
                leg,
                source_ms,
                bids,
                asks,
            } => {
                require(
                    *source_ms > 0
                        && *source_ms <= self.now
                        && bids.len() <= 1024
                        && asks.len() <= 1024,
                    "paired book bounds/causality",
                )?;
                let levels = |rows: &[(u32, i64)]| -> Result<Vec<_>> {
                    rows.iter()
                        .map(|(p, q)| Ok((Price::new(*p), Qty::new(*q)?)))
                        .collect()
                };
                let bids = levels(bids)?;
                let asks = levels(asks)?;
                let v = self.venue_mut(*market, *leg)?;
                v.depth
                    .snapshot(*source_ms, &bids, &asks)
                    .map_err(|_| Error::Invalid("paired invalid book"))?;
                sim(v.matcher.observe(&v.depth))?;
            }
            Input::BookGap { market } => self.gap(*market)?,
            Input::Finality {
                execution,
                reversed,
            } => {
                let row = self.rows.iter().find(|r| r.id == *execution).cloned();
                if row.is_none() {
                    let old = historical
                        .execution
                        .as_ref()
                        .filter(|r| r.id == *execution)
                        .ok_or(Error::Invalid("paired unknown execution"))?;
                    require(
                        old.status
                            == if *reversed {
                                Finality::Reversed
                            } else {
                                Finality::Final
                            },
                        "paired conflicting archived finality",
                    )?;
                    return self.advance();
                }
                let row = row.ok_or(Error::Invalid("paired missing execution"))?;
                let state = if *reversed {
                    Settlement::Reversed
                } else {
                    Settlement::Final
                };
                if !self.execution.orders().contains_key(&row.order) {
                    require(self.retired(row.order), "paired settlement order")?;
                }
                let change = self.execution.observe(crate::account::ExecutionFact {
                    instrument: self.market(row.market)?.token(row.leg)?,
                    key: row.key()?,
                    execution: row.execution()?,
                    state,
                    evidence: Evidence::Direct,
                })?;
                self.rows
                    .iter_mut()
                    .find(|r| r.id == *execution)
                    .ok_or(Error::Invalid("paired missing execution"))?
                    .status = Finality::from_change(change)?;
                if change.reversed() {
                    self.finish(row.order, "execution_reversed")?;
                }
            }
        }
        self.advance()?;
        if let Input::Trade {
            market,
            leg,
            source_ms,
            sell_aggressor,
            price_pips,
            qty_micros,
        } = &event.input
        {
            self.venue(*market, *leg)?;
            require(
                *source_ms > 0 && *source_ms <= self.now && *qty_micros > 0,
                "paired trade causality",
            )?;
            require((1..10000).contains(price_pips), "paired trade price")?;
            if self.fresh(*market)
                && self.now.saturating_sub(*source_ms) <= 2000
                && self
                    .venue(*market, *leg)?
                    .depth
                    .timestamp_ms()
                    .is_some_and(|at| *source_ms >= at)
            {
                let fills = sim(self.venue_mut(*market, *leg)?.matcher.trade_at(
                    if *sell_aggressor {
                        Side::Sell
                    } else {
                        Side::Buy
                    },
                    Price::new(*price_pips),
                    *qty_micros,
                    *source_ms,
                ))?;
                self.fills(*market, *leg, fills)?;
                self.sync()?;
            }
        }
        Ok(())
    }
}
