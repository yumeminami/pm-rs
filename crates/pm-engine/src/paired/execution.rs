//! Paper order arrival, matching and explicit settlement amounts for one account.
//! Conservative reserves cover per-fill rounding; proposals never count as fills.
use super::{
    add,
    config::Leg,
    plus, sim,
    state::{
        cost, fee_unit, key, Finality, Kind, Order, OrderData, Row, Spec, State, EXECUTION_LIMIT,
        ORDER_LIMIT,
    },
};
use crate::{require, Error, Result};
use pm_ledger::{Evidence, Settlement};
use pm_oms::{sim::Fill, strategy as s};
use pm_types::{Intent, IntentId, OrderType, Price, Qty, Side, UnixSeconds};
impl State {
    fn budget_plan(&self, spec: &Spec) -> Result<Option<crate::strategy_runtime::budget::Plan>> {
        if spec.kind == Kind::Maker
            || self
                .parameters
                .as_ref()
                .is_none_or(|p| p.document.v3_budget_taker.is_none())
        {
            return Ok(None);
        }
        // An explicit zero-cap symbol cannot fall back to the legacy share path,
        // including when replay applies recorded operations without the policy.
        let limits = self
            .budget_for_market(spec.market)?
            .ok_or(Error::Invalid("paired budget taker disabled"))?;
        let plan = limits
            .plan(
                spec.qty_micros,
                spec.price_pips,
                self.venue(spec.market, spec.leg)?.tick_pips,
                self.market(spec.market)?.min_qty_micros,
            )?
            .ok_or(Error::Invalid("paired budget amount/minimum"))?;
        Ok(Some(plan))
    }
    pub fn intent(&self, spec: &Spec) -> Result<Intent> {
        Ok(self.submission(spec)?.intent())
    }
    pub fn submission(&self, spec: &Spec) -> Result<pm_oms::Submission> {
        let m = self.market(spec.market)?;
        pm_types::price_on_market_tick(
            Price::new(spec.price_pips),
            Price::new(self.venue(spec.market, spec.leg)?.tick_pips),
        )?;
        let intent = if let Some(plan) = self.budget_plan(spec)? {
            Intent::buy_budget(
                IntentId::new(spec.id)?,
                m.token(spec.leg)?,
                plan.budget,
                OrderType::Fok,
            )?
        } else {
            Intent::new(
                IntentId::new(spec.id)?,
                m.token(spec.leg)?,
                Side::Buy,
                Price::new(spec.price_pips),
                Qty::new(spec.qty_micros)?,
                if spec.kind == Kind::Maker {
                    OrderType::Gtd
                } else {
                    OrderType::Fok
                },
                UnixSeconds::new(if spec.kind == Kind::Maker {
                    spec.expires_ms / 1000
                } else {
                    0
                }),
            )?
        };
        pm_oms::Submission::new(intent, spec.kind == Kind::Maker)
            .map_err(|_| Error::Invalid("paired post-only GTD"))
    }
    pub fn place(&mut self, spec: Spec) -> Result<()> {
        require(
            spec.id == self.next_id && self.execution.orders().len() < ORDER_LIMIT,
            "paired order identity/capacity",
        )?;
        let m = self.market(spec.market)?;
        require(
            !self.paused
                && m.quoting(self.now)
                && self.fresh(m.id)
                && spec.qty_micros >= m.min_qty_micros
                && spec.expires_ms
                    == m.quote_end_s
                        .checked_mul(1000)
                        .ok_or(Error::Invalid("paired expiry"))?
                && spec.ready_ms
                    == if spec.kind == Kind::Fok {
                        self.now
                    } else {
                        add(self.now, s::LATENCY_MS)?
                    },
            "paired order boundary",
        )?;
        let intent = self.intent(&spec)?;
        // An order's market stays resident until every order is terminal, so its
        // fills cannot exceed the 4096 resident rows. Cash and fee each round by
        // <1 micro per fill, even when other paid markets leave the working set.
        let cash_cap = match self.budget_plan(&spec)? {
            Some(plan) => plan.hold,
            None => plus(cost(spec.qty_micros, self.unit(&spec)?)?, 8192)?,
        };
        require(
            cash_cap <= self.execution_budget(spec.market)?,
            "paired unfunded order",
        )?;
        let id = spec.id;
        self.execution.insert(Order::new(
            pm_risk::OrderRisk::cash_ceiling(intent, pm_types::Micros::new(cash_cap))?,
            OrderData {
                spec,
                cancel_at: None,
                reason: "reserved".into(),
            },
        )?)?;
        self.next_id = add(self.next_id, 1)?;
        if self
            .execution
            .orders()
            .get(&id)
            .is_some_and(|o| o.spec.kind == Kind::Fok)
        {
            self.arrive(id)?;
        }
        Ok(())
    }
    pub(super) fn arrive(&mut self, id: u64) -> Result<()> {
        let spec = self
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("paired missing arrival"))?
            .spec
            .clone();
        if self.paused || !self.fresh(spec.market) || !self.market(spec.market)?.quoting(self.now) {
            return self.finish(id, "arrival_not_ready");
        }
        let submission = self.submission(&spec)?;
        let now = self.now;
        let fills = match self
            .venue_mut(spec.market, spec.leg)?
            .matcher
            .submit_order_at(submission, now)
        {
            Ok(fills) => fills,
            Err(pm_oms::sim::Error::PostOnly) => {
                let o = self
                    .execution
                    .order_mut(&id)
                    .ok_or(Error::Invalid("paired missing arrival"))?;
                o.observe_state(pm_oms::OrderState::Rejected, 0, true)?;
                o.reason = "post_only_cross".into();
                return Ok(());
            }
            other => sim(other)?,
        };
        self.execution
            .order_mut(&id)
            .ok_or(Error::Invalid("paired missing arrival"))?
            .observe_state(pm_oms::OrderState::Live, 0, false)?;
        self.fills(spec.market, spec.leg, fills)?;
        self.sync()
    }
    pub(super) fn fills(&mut self, market: u64, leg: Leg, fills: Vec<Fill>) -> Result<()> {
        require(
            self.rows
                .len()
                .checked_add(fills.len())
                .is_some_and(|n| n <= EXECUTION_LIMIT),
            "paired execution capacity",
        )?;
        let instrument = self.market(market)?.token(leg)?;
        for f in fills {
            let fee = if f.maker {
                0
            } else {
                cost(
                    f.shares,
                    fee_unit(self.params_for_market(market)?.fee_rate_ppt, f.price.pips())?,
                )?
            };
            let mut row = Row {
                id: add(self.execution_count()?, 1)?,
                order: f.id.get(),
                market,
                leg,
                price_pips: f.price.pips(),
                shares: f.shares,
                cash: f.cash,
                fee,
                maker: f.maker,
                at_ms: self.now,
                status: Finality::Provisional,
            };
            let o = self
                .execution
                .order_mut(&f.id.get())
                .ok_or(Error::Invalid("paired fill identity"))?;
            require(
                o.spec.market == market && o.spec.leg == leg,
                "paired fill instrument",
            )?;
            let change = self.execution.execute(
                crate::account::ExecutionFact {
                    instrument,
                    key: row.key()?,
                    execution: row.execution()?,
                    state: Settlement::Provisional,
                    evidence: Evidence::Direct,
                },
                |projection| {
                    let core = projection
                        .order()
                        .ok_or(Error::Invalid("paired fill identity"))?;
                    require(core.risk().within_ceiling()?, "paired fill reserve")
                },
            )?;
            row.status = Finality::from_change(change)?;
            if !f.maker {
                self.venue_mut(market, leg)?.taken = true;
            }
            if let Some(h) = &mut self.history {
                h.last_execution = row.id;
            }
            self.rows.push(row);
        }
        Ok(())
    }
    pub(super) fn sync(&mut self) -> Result<()> {
        for o in self.execution.orders_mut().filter(|o| o.active()) {
            let v = self
                .venues
                .get(&key(o.spec.market, o.spec.leg))
                .ok_or(Error::Invalid("paired sync instrument"))?;
            if let Some(m) = v.matcher.order(IntentId::new(o.spec.id)?) {
                o.observe_state(m.state, m.matched_shares, false)?;
                o.reason = format!("{:?}", m.state);
            }
        }
        Ok(())
    }
    pub(super) fn advance(&mut self) -> Result<()> {
        self.cycle_advance()?;
        let ending: Vec<_> = self
            .execution
            .orders()
            .values()
            .filter(|o| {
                o.active()
                    && (o.spec.expires_ms <= self.now
                        || o.cancel_at.is_some_and(|at| at <= self.now))
            })
            .map(|o| o.spec.id)
            .collect();
        for id in ending {
            self.finish(id, "expired_or_canceled")?;
        }
        let ready: Vec<_> = self
            .execution
            .orders()
            .values()
            .filter(|o| {
                o.core().waiting() && o.spec.kind == Kind::Maker && o.spec.ready_ms <= self.now
            })
            .map(|o| o.spec.id)
            .collect();
        for id in ready {
            self.arrive(id)?;
        }
        Ok(())
    }
}
