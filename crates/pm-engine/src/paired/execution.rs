//! Paper order arrival, matching and explicit settlement amounts for one account.
//! Conservative reserves cover per-fill rounding; proposals never count as fills.
use super::{
    add,
    config::Leg,
    plus, sim,
    state::{
        cost, fee_unit, key, Finality, Kind, Order, Phase, Row, Spec, State, EXECUTION_LIMIT,
        ORDER_LIMIT,
    },
};
use crate::{require, Error, Result};
use pm_ledger::{Evidence, Settlement};
use pm_oms::{sim::Fill, strategy as s};
use pm_types::{Intent, IntentId, OrderType, Price, Qty, Side, UnixSeconds};
impl State {
    pub fn intent(&self, spec: &Spec) -> Result<Intent> {
        Ok(self.submission(spec)?.intent())
    }
    pub fn submission(&self, spec: &Spec) -> Result<pm_oms::Submission> {
        let m = self.market(spec.market)?;
        pm_types::price_on_market_tick(
            Price::new(spec.price_pips),
            Price::new(self.venue(spec.market, spec.leg)?.tick_pips),
        )?;
        let intent = Intent::new(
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
        )?;
        pm_oms::Submission::new(intent, spec.kind == Kind::Maker)
            .map_err(|_| Error::Invalid("paired post-only GTD"))
    }
    pub fn place(&mut self, spec: Spec) -> Result<()> {
        require(
            spec.id == self.next_id && self.orders.len() < ORDER_LIMIT,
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
        let cash_cap = plus(cost(spec.qty_micros, self.unit(&spec)?)?, 8192)?;
        require(
            cash_cap <= self.execution_budget(spec.market)?,
            "paired unfunded order",
        )?;
        let id = spec.id;
        self.orders.insert(
            id,
            Order {
                remaining: spec.qty_micros,
                spec,
                phase: Phase::Waiting,
                cancel_at: None,
                risk: pm_risk::OrderRisk::cash_ceiling(intent, pm_types::Micros::new(cash_cap))?,
                reason: "reserved".into(),
            },
        );
        self.next_id = add(self.next_id, 1)?;
        if self
            .orders
            .get(&id)
            .is_some_and(|o| o.spec.kind == Kind::Fok)
        {
            self.arrive(id)?;
        }
        Ok(())
    }
    pub(super) fn arrive(&mut self, id: u64) -> Result<()> {
        let spec = self
            .orders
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
                    .orders
                    .get_mut(&id)
                    .ok_or(Error::Invalid("paired missing arrival"))?;
                o.phase = Phase::Rejected;
                o.risk.close();
                o.reason = "post_only_cross".into();
                return Ok(());
            }
            other => sim(other)?,
        };
        self.orders
            .get_mut(&id)
            .ok_or(Error::Invalid("paired missing arrival"))?
            .phase = Phase::Live;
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
                .orders
                .get_mut(&f.id.get())
                .ok_or(Error::Invalid("paired fill identity"))?;
            require(
                o.spec.market == market && o.spec.leg == leg,
                "paired fill instrument",
            )?;
            let change = self.ledger.projected(
                instrument,
                row.key()?,
                row.execution()?,
                Settlement::Provisional,
                Evidence::Direct,
            )?;
            let risk = o.risk.projected(change)?;
            require(risk.within_ceiling()?, "paired fill reserve")?;
            self.ledger.observe_change(
                instrument,
                row.key()?,
                row.execution()?,
                Settlement::Provisional,
                Evidence::Direct,
            )?;
            o.risk = risk;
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
        for o in self.orders.values_mut().filter(|o| o.active()) {
            let v = self
                .venues
                .get(&key(o.spec.market, o.spec.leg))
                .ok_or(Error::Invalid("paired sync instrument"))?;
            if let Some(m) = v.matcher.order(IntentId::new(o.spec.id)?) {
                o.remaining = m.remaining;
                o.phase = if m.active() {
                    Phase::Live
                } else {
                    Phase::Finished
                };
                if !m.active() {
                    o.risk.close();
                }
                o.reason = format!("{:?}", m.state);
            }
        }
        Ok(())
    }
    pub(super) fn advance(&mut self) -> Result<()> {
        self.cycle_advance()?;
        let ending: Vec<_> = self
            .orders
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
            .orders
            .values()
            .filter(|o| {
                o.phase == Phase::Waiting
                    && o.spec.kind == Kind::Maker
                    && o.spec.ready_ms <= self.now
            })
            .map(|o| o.spec.id)
            .collect();
        for id in ready {
            self.arrive(id)?;
        }
        Ok(())
    }
}
