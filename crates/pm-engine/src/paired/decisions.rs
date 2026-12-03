//! Policy runs only while planning or explicitly resimulating. Recovery applies Ops.
use super::{
    add,
    config::Leg,
    state::{Kind, State},
};
use crate::{require, Error, Result};
use pm_oms::strategy as s;

pub use crate::strategy_runtime::{Decisions, Op, Valuation};
impl State {
    fn valuation(&self, market: u64) -> Result<Valuation> {
        let m = self.market(market)?;
        let held = if self.paused {
            Some("paused")
        } else if !m.quoting(self.now) {
            Some("outside_quote_window")
        } else if !self.fresh(market) {
            Some("paired_book_coverage")
        } else {
            None
        };
        let r = self
            .references
            .get(&m.symbol)
            .ok_or(Error::Invalid("paired reference identity"))?;
        crate::strategy_runtime::valuation(
            m,
            self.now,
            self.params_for_market(market)?.shrink_ppt,
            &r.spot,
            &r.twap,
            self.book(market, Leg::Up)?,
            held,
        )
    }
    fn apply_op(&mut self, market: u64, leg: Leg, op: &Op) -> Result<()> {
        if let Op::Place { spec } = op {
            require(
                spec.market == market && spec.leg == leg,
                "paired decision instrument",
            )?;
            return self.place(spec.clone());
        }
        let id = match op {
            Op::Cancel { id, .. } | Op::Consume { id } | Op::Keep { id } => *id,
            Op::Place { .. } => return Err(Error::Invalid("paired operation")),
        };
        let o = self
            .execution
            .order_mut(&id)
            .ok_or(Error::Invalid("paired decision order"))?;
        require(
            o.active() && o.spec.market == market && o.spec.leg == leg,
            "paired decision scope",
        )?;
        match op {
            Op::Cancel { ready_ms, .. } => {
                require(
                    o.spec.kind == Kind::Maker && *ready_ms == add(self.now, s::LATENCY_MS)?,
                    "paired cancel timing",
                )?;
                o.cancel_at = Some(o.cancel_at.map_or(*ready_ms, |old| old.min(*ready_ms)));
            }
            Op::Keep { .. } => require(
                o.spec.kind == Kind::Maker && o.cancel_at.is_none(),
                "paired keep identity",
            )?,
            Op::Consume { .. } => {
                require(o.spec.kind == Kind::WaitingTake, "paired consume identity")?;
                self.finish(id, "pending_consumed")?;
            }
            Op::Place { .. } => return Err(Error::Invalid("paired operation")),
        }
        Ok(())
    }
    pub fn apply_decisions(&mut self, decisions: &Decisions) -> Result<()> {
        require(
            decisions.valuations.len() == self.config.markets.len() && decisions.steps.len() <= 512,
            "paired decision bounds",
        )?;
        for (market, v) in self.config.markets.iter().zip(&decisions.valuations) {
            require(
                market.id == v.market
                    && v.reason.len() <= 64
                    && v.fair_value_ppt
                        .is_none_or(|p| (0..=1_000_000_000_000).contains(&p)),
                "paired valuation identity",
            )?;
        }
        self.quote_values.record(self.now, &decisions.valuations);
        self.valuations = decisions.valuations.clone();
        for step in &decisions.steps {
            require(
                step.reason.len() <= 128 && step.operations.len() <= 4,
                "paired step bounds",
            )?;
            for op in &step.operations {
                self.apply_op(step.market, step.leg, op)?;
            }
        }
        Ok(())
    }
    pub fn decide(&mut self) -> Result<Decisions> {
        crate::strategy_runtime::decide(self)
    }
}

impl crate::strategy_runtime::Runtime for State {
    fn valuations(&mut self) -> Result<Vec<Valuation>> {
        let values = self
            .config
            .markets
            .iter()
            .map(|m| self.valuation(m.id))
            .collect::<Result<Vec<_>>>()?;
        self.quote_values.record(self.now, &values);
        self.valuations = values.clone();
        Ok(values)
    }
    fn lane(&self, market: u64, leg: Leg) -> Result<Option<crate::strategy_runtime::Lane>> {
        let m = self.market(market)?.clone();
        if self.paused || !m.quoting(self.now) {
            return Ok(None);
        }
        let pending = self
            .active_id(market, leg, Kind::WaitingTake)
            .map(|id| -> Result<s::PendingTake> {
                let o = self
                    .execution
                    .orders()
                    .get(&id)
                    .ok_or(Error::Invalid("paired pending identity"))?;
                Ok(s::PendingTake {
                    reservation_id: id,
                    limit_pips: o.spec.price_pips,
                    ready_ms: o.spec.ready_ms,
                })
            })
            .transpose()?;
        let budget_taker = self.budget_for_market(market)?;
        Ok(Some(crate::strategy_runtime::Lane {
            market: m,
            now: self.now,
            params: self.params_for_market(market)?.clone(),
            positions: self.positions()?,
            reservations: self.reservations()?,
            book: self.book(market, leg)?,
            quote_value: self.quote_values.get(market, self.now),
            old_maker: self.active_id(market, leg, Kind::Maker),
            pending,
            taken: self.venue(market, leg)?.taken,
            next_id: self.next_id,
            tick_pips: self.venue(market, leg)?.tick_pips,
            order_count: self.execution.orders().len(),
            cash_budget: self.execution_budget(market)?,
            taker_enabled: budget_taker.is_some()
                || self
                    .parameters
                    .as_ref()
                    .is_none_or(|p| p.document.v3_budget_taker.is_none()),
            budget_taker,
            send_window: [true; 2],
        }))
    }
    fn apply(&mut self, market: u64, leg: Leg, operation: &Op) -> Result<()> {
        self.apply_op(market, leg, operation)
    }
}
