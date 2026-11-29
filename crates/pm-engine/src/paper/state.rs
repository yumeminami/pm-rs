//! Explicit-time paper fold. Clone/plan is discarded on any error before commit.
use super::{
    add,
    config::{Config, OrderInput},
    sim,
};
use crate::{require, runtime_control as runtime, Error, Result};
use pm_feeds::{BookTracker, MarketFact, StreamEvent};
use pm_oms::sim::Matcher;
use pm_types::{DepthBook, IntentId, OrderType};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub at_ms: u64,
    pub input: Input,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Start { uid: u32 },
    Link { generation: u64, online: bool },
    Market { event: StreamEvent, age_ms: u64 },
    Clock,
    Control { uid: u32, request: pm_ctl::Request },
}
pub type Order = crate::account::Record<OrderData>;

#[derive(Clone)]
pub struct OrderData {
    pub input: OrderInput,
    pub receive_order: u64,
    pub arrival: u64,
    pub cancel_at: Option<u64>,
    pub reason: Option<String>,
    pub maker_basis: i64,
    pub taker_basis: i64,
}
impl crate::account::Context for OrderData {}
impl Order {
    pub fn phase(&self) -> &'static str {
        if self.core().state() == pm_oms::OrderState::Rejected {
            "rejected"
        } else if self.core().terminal() {
            "finished"
        } else if self.core().waiting() {
            "pending"
        } else {
            "active"
        }
    }
}
impl Serialize for Order {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let totals = self.core().risk().totals();
        let gross = self
            .maker_basis
            .checked_add(self.taker_basis)
            .ok_or_else(|| serde::ser::Error::custom("paper gross cash overflow"))?;
        let mut row = serializer.serialize_struct("Order", 12)?;
        row.serialize_field("input", &self.input)?;
        row.serialize_field("receive_order", &self.receive_order)?;
        row.serialize_field("arrival", &self.arrival)?;
        row.serialize_field("cancel_at", &self.cancel_at)?;
        row.serialize_field("phase", &self.phase())?;
        row.serialize_field("reason", &self.reason)?;
        row.serialize_field(
            "cash_cap",
            &self.core().risk().ceiling().map_or(0, |n| n.micros()),
        )?;
        row.serialize_field("gross_cash", &gross)?;
        row.serialize_field("shares", &totals.gross)?;
        row.serialize_field("maker_basis", &self.maker_basis)?;
        row.serialize_field("taker_basis", &self.taker_basis)?;
        row.serialize_field("fees", &totals.cash_fees)?;
        row.end()
    }
}
#[derive(Clone)]
pub struct State {
    pub config: Config,
    pub book: BookTracker,
    pub depth: DepthBook,
    pub matcher: Matcher,
    pub executions: Vec<super::accounting::ExecutionRow>,
    pub execution: crate::account::ExecutionAccount<OrderData>,
    pub runtime: Option<runtime::State>,
    pub now: u64,
    pub generation: u64,
    pub online: bool,
    pub book_received_ms: Option<u64>,
    pub gaps: u64,
    pub tick: u32,
    pub resolution: Option<(u32, String)>,
}
impl State {
    pub fn new(config: Config) -> Result<Self> {
        let book = BookTracker::new(config.binding()?)?;
        Ok(Self {
            book,
            depth: DepthBook::default(),
            matcher: Matcher::new(config.model.matcher()),
            execution: crate::account::ExecutionAccount::new(
                pm_types::Micros::new(config.cash_micros),
                &[(
                    pm_types::InstrumentId::from_decimal_str(&config.token)?,
                    pm_types::Micros::new(config.shares_micros),
                )],
                1,
                4096,
                Some(pm_oms::sim::ORDER_LIMIT),
            )?,
            executions: Vec::new(),
            runtime: None,
            now: 0,
            generation: 0,
            online: false,
            book_received_ms: None,
            gaps: 0,
            tick: config.tick_pips,
            resolution: None,
            config,
        })
    }
    pub fn fresh(&self) -> bool {
        self.online
            && self.generation == self.book.generation()
            && self.book.ready()
            && self.matcher.ready()
            && self
                .book_received_ms
                .is_some_and(|t| self.now.saturating_sub(t) <= self.config.book_max_age_ms)
            && self.depth.timestamp_ms().is_some_and(|t| {
                t <= self.now.saturating_add(1000)
                    && self.now.saturating_sub(t) <= self.config.book_max_age_ms
            })
    }
    pub fn cancel_now(&mut self, id: u64, reason: &str) -> Result<()> {
        if self.matcher.order(IntentId::new(id)?).is_some() {
            sim(self.matcher.cancel(IntentId::new(id)?))?;
        }
        let o = self
            .execution
            .order_mut(&id)
            .ok_or(Error::Invalid("paper unknown order"))?;
        if o.core().active() {
            o.reason = Some(reason.into());
            o.cancel_at = None;
        }
        o.cancel_confirmed()?;
        Ok(())
    }
    fn cancel_quotes(&mut self, reason: &str) -> Result<()> {
        let ids: Vec<_> = self.execution.orders().keys().copied().collect();
        for id in ids {
            self.cancel_now(id, reason)?;
        }
        Ok(())
    }
    pub fn gap(&mut self, reason: &str) -> Result<()> {
        self.cancel_quotes(reason)?;
        self.matcher.gap();
        self.depth = DepthBook::default();
        self.book_received_ms = None;
        self.gaps = add(self.gaps, 1)?;
        Ok(())
    }
    fn control_state(
        &mut self,
        action: runtime::Action,
        uid: u32,
        request_id: &str,
        reason: &str,
    ) -> Result<()> {
        let session = self.runtime.as_ref().map_or(0, |s| s.session);
        let record = runtime::plan(
            self.runtime.as_ref(),
            runtime::State {
                maintenance: false,
                session: if action == runtime::Action::Start {
                    add(session, 1)?
                } else {
                    session
                },
                paused: true,
                cancel_all: false,
                action,
                actor_uid: uid,
                request_id: request_id.into(),
                reason: reason.into(),
                at: self.now / 1000,
            },
        )?;
        runtime::apply(&mut self.runtime, &record)
    }
    fn cancel_later(&mut self, id: u64) -> Result<()> {
        let at = add(self.now, self.config.cancel_latency_ms)?;
        let o = self
            .execution
            .order_mut(&id)
            .ok_or(Error::Invalid("paper unknown order"))?;
        if o.core().active() {
            let at = at.max(o.arrival);
            o.cancel_at = Some(o.cancel_at.map_or(at, |old| old.min(at)));
        }
        Ok(())
    }
    fn control(&mut self, uid: u32, r: &pm_ctl::Request) -> Result<()> {
        require(r.validate(), "paper invalid control")?;
        require(
            r.session == self.runtime.as_ref().map_or(0, |s| s.session),
            "paper stale session",
        )?;
        use pm_ctl::Action as A;
        match &r.action {
            A::AutoParameters | A::AutoConfigure { .. } => {
                return Err(Error::Invalid("automatic-only command"))
            }
            A::PairedParameters | A::PairedConfigure { .. } => {
                return Err(Error::Invalid("paired-only command"))
            }
            A::Info => {}
            A::Pause { reason } => {
                self.control_state(runtime::Action::Pause, uid, &r.request_id, reason)?
            }
            A::Resume { approval } => {
                self.control_state(runtime::Action::Resume, uid, &r.request_id, approval)?
            }
            A::Shutdown { reason } => {
                self.control_state(runtime::Action::Shutdown, uid, &r.request_id, reason)?;
                self.gap("shutdown")?;
            }
            A::Cancel { id } => self.cancel_later(*id)?,
            A::CancelAll => {
                self.control_state(
                    runtime::Action::CancelAll,
                    uid,
                    &r.request_id,
                    "paper cancel all",
                )?;
                let ids: Vec<_> = self.execution.orders().keys().copied().collect();
                for id in ids {
                    self.cancel_later(id)?;
                }
            }
            A::Place { input } => self.place(serde_json::from_value(input.clone())?)?,
            A::PaperResolve {
                payout_pips,
                reference,
            } => {
                require(
                    self.now >= self.config.market_end_ms,
                    "paper resolution before end",
                )?;
                let resolution = (*payout_pips, reference.clone());
                require(
                    self.resolution
                        .as_ref()
                        .is_none_or(|old| *old == resolution),
                    "paper resolution conflict",
                )?;
                self.resolution = Some(resolution);
            }
            A::ResumeBalances { .. } | A::RedeemRequests | A::RedeemResult { .. } => {
                return Err(Error::Invalid("live-only command"))
            }
        }
        Ok(())
    }
    fn place(&mut self, input: OrderInput) -> Result<()> {
        let intent = input.intent(&self.config, self.tick)?;
        require(
            !self.execution.orders().contains_key(&input.id),
            "paper duplicate order id",
        )?;
        require(
            self.execution.orders().len() < pm_oms::sim::ORDER_LIMIT,
            "paper order limit",
        )?;
        let expiry = intent
            .expiration()
            .seconds()
            .checked_mul(1000)
            .ok_or(Error::Invalid("paper expiry"))?;
        let cap = self.cash_cap(&intent)?;
        let reason = if self.runtime.as_ref().is_none_or(|s| s.paused) {
            Some("paused")
        } else if self.now >= self.config.market_end_ms
            || (intent.order_type() == OrderType::Gtd && expiry <= self.now)
        {
            Some("expired")
        } else if !self.fresh() {
            Some("book-unavailable")
        } else if !self.funds(&intent, cap)? {
            Some("insufficient-funds")
        } else {
            None
        };
        let receive_order = u64::try_from(self.execution.orders().len())
            .map_err(|_| Error::Invalid("paper order sequence"))?;
        let risk = if intent.side() == pm_types::Side::Buy {
            pm_risk::OrderRisk::cash_ceiling(intent, pm_types::Micros::new(cap))?
        } else {
            pm_risk::OrderRisk::new(intent, pm_types::Micros::new(0), pm_types::Micros::new(0))?
        };
        let id = input.id;
        let rejected = reason.is_some();
        self.execution.insert(Order::new(
            risk,
            OrderData {
                input,
                receive_order,
                arrival: add(self.now, self.config.submit_latency_ms)?,
                cancel_at: None,
                reason: reason.map(str::to_owned),
                maker_basis: 0,
                taker_basis: 0,
            },
        )?)?;
        if rejected {
            self.execution
                .order_mut(&id)
                .ok_or(Error::Invalid("paper rejection owner"))?
                .observe_state(pm_oms::OrderState::Rejected, 0, true)?;
        }
        Ok(())
    }
    fn advance(&mut self) -> Result<()> {
        if self.matcher.ready() && !self.fresh() {
            self.gap("stale-book")?;
        }
        // Equal-time arrivals preserve journal receive order, not caller IDs.
        // Event kinds tie-break as expiry, place, cancel.
        let mut jobs = Vec::new();
        for (&id, o) in self.execution.orders() {
            if !o.core().active() {
                continue;
            }
            let expiry = if o.input.expiration == 0 {
                self.config.market_end_ms
            } else {
                o.input
                    .expiration
                    .checked_mul(1000)
                    .ok_or(Error::Invalid("paper expiry"))?
                    .min(self.config.market_end_ms)
            };
            if expiry <= self.now {
                jobs.push((expiry, 0, o.receive_order, id));
            }
            if o.core().waiting() && o.arrival <= self.now {
                jobs.push((o.arrival, 1, o.receive_order, id));
            }
            if let Some(t) = o.cancel_at {
                if t <= self.now {
                    jobs.push((t, 2, o.receive_order, id));
                }
            }
        }
        jobs.sort();
        for (_, kind, _, id) in jobs {
            let o = self
                .execution
                .orders()
                .get(&id)
                .ok_or(Error::Invalid("paper job"))?;
            if !o.core().active() {
                continue;
            }
            if kind != 1 {
                self.cancel_now(id, if kind == 0 { "expired" } else { "canceled" })?;
                continue;
            }
            if !self.fresh() {
                self.cancel_now(id, "book-unavailable-at-arrival")?;
                continue;
            }
            if self.now >= self.config.market_end_ms
                || (o.input.expiration > 0 && self.now / 1000 >= o.input.expiration)
            {
                self.cancel_now(id, "expired-before-arrival-processing")?;
                continue;
            }
            let submission = o.input.submission(&self.config, self.tick)?;
            match self.matcher.submit_order_at(submission, self.now) {
                Ok(fills) => {
                    self.execution
                        .order_mut(&id)
                        .ok_or(Error::Invalid("paper arrival"))?
                        .observe_state(pm_oms::OrderState::Live, 0, false)?;
                    self.book_fills(fills)?;
                }
                Err(e) => {
                    let o = self
                        .execution
                        .order_mut(&id)
                        .ok_or(Error::Invalid("paper reject"))?;
                    o.observe_state(pm_oms::OrderState::Rejected, 0, true)?;
                    o.reason = Some(format!("{e:?}"));
                }
            }
        }
        self.sync_orders()?;
        if self.runtime.as_ref().is_some_and(|s| s.cancel_all)
            && !self.execution.orders().values().any(|o| o.core().active())
        {
            self.control_state(
                runtime::Action::CancelAllFinished,
                0,
                "paper-owner",
                "paper cancel complete",
            )?;
        }
        self.settle()
    }
    pub fn sync_orders(&mut self) -> Result<()> {
        for o in self
            .execution
            .orders_mut()
            .filter(|o| o.core().active() && !o.core().waiting())
        {
            let m = self
                .matcher
                .order(IntentId::new(o.input.id)?)
                .ok_or(Error::Invalid("paper missing matcher order"))?;
            o.observe_state(m.state, m.matched_shares, false)?;
            if !m.active() {
                o.cancel_at = None;
            }
        }
        Ok(())
    }
    fn market(&mut self, event: &StreamEvent, age_ms: u64) -> Result<()> {
        let facts = self.book.apply_with_facts(event)?;
        if !self.book.ready() || !self.online || self.generation != event.generation() {
            if self.matcher.ready() {
                self.gap("feed-gap")?;
            }
            return Ok(());
        }
        // Validate the complete frame before arrivals: malformed/gapped input
        // must not execute a scheduled taker against the previous book.
        self.advance()?;
        for fact in facts {
            match fact {
                MarketFact::Snapshot { at, bids, asks } => {
                    self.depth
                        .snapshot(at, &bids, &asks)
                        .map_err(|_| Error::Invalid("paper snapshot"))?;
                    sim(self.matcher.observe(&self.depth))?;
                    self.book_received_ms = Some(self.now.saturating_sub(age_ms));
                }
                MarketFact::Changes { at, updates } => {
                    if self.depth.timestamp_ms().is_some() {
                        self.depth
                            .changes(at, &updates)
                            .map_err(|_| Error::Invalid("paper delta"))?;
                        sim(self.matcher.observe(&self.depth))?;
                        self.book_received_ms = Some(self.now.saturating_sub(age_ms));
                    }
                }
                MarketFact::Tick { pips, .. } => {
                    if pips != self.tick {
                        self.cancel_quotes("tick-change")?;
                        self.tick = pips;
                    }
                }
                MarketFact::Trade {
                    at,
                    side,
                    price,
                    size: Some(size),
                } => {
                    if self.fresh()
                        && age_ms <= self.config.book_max_age_ms
                        && at <= self.now.saturating_add(1000)
                        && self.now.saturating_sub(at) <= self.config.book_max_age_ms
                        && self.depth.timestamp_ms().is_some_and(|t| at >= t)
                    {
                        let fills = sim(self.matcher.trade_at(side, price, size.micros(), at))?;
                        self.book_fills(fills)?;
                    }
                }
                MarketFact::Trade { size: None, .. } => {}
            }
        }
        self.sync_orders()
    }
    pub fn fold(&mut self, event: &Event) -> Result<()> {
        require(
            event.at_ms >= self.now && event.at_ms >= 1000,
            "paper clock regression",
        )?;
        self.now = event.at_ms;
        // Fence disconnections/restarts BEFORE processing previously scheduled jobs.
        match &event.input {
            Input::Start { uid } => {
                self.gap("restart-coverage-gap")?;
                self.book = BookTracker::new(self.config.binding()?)?;
                self.online = false;
                self.generation = 0;
                self.control_state(runtime::Action::Start, *uid, "paper-start", "paper session")?;
            }
            Input::Link { generation, online } => {
                require(*generation >= self.generation, "paper link generation")?;
                if *generation != self.generation || !online {
                    self.gap("connection-coverage-gap")?;
                }
                self.generation = *generation;
                self.online = *online;
            }
            _ => {}
        }
        if !matches!(event.input, Input::Market { .. }) {
            self.advance()?;
        }
        match &event.input {
            Input::Market { event, age_ms } => self.market(event, *age_ms)?,
            Input::Control { uid, request } => self.control(*uid, request)?,
            _ => {}
        }
        self.advance()
    }
}
