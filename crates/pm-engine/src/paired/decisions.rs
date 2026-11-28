//! Policy runs only while planning or explicitly resimulating. Recovery applies Ops.
use super::{
    add,
    config::Leg,
    policy,
    state::{cost, Kind, Spec, State, ORDER_LIMIT},
};
use crate::{require, Error, Result};
use pm_oms::strategy as s;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Valuation {
    pub market: u64,
    pub fair_value_ppt: Option<i64>,
    pub reason: String,
    pub probability_ppt: Option<i64>,
    pub reference_micros: Option<i64>,
    pub spot_micros: Option<i64>,
    pub sigma_ppt: Option<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Cancel { id: u64, ready_ms: u64 },
    Consume { id: u64 },
    Keep { id: u64 },
    Place { spec: Spec },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub market: u64,
    pub leg: Leg,
    pub taker: bool,
    pub reason: String,
    pub operations: Vec<Op>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decisions {
    pub valuations: Vec<Valuation>,
    pub steps: Vec<Step>,
}
impl State {
    fn valuation(&self, market: u64) -> Result<Valuation> {
        let m = self.market(market)?;
        let mut v = Valuation {
            market,
            fair_value_ppt: None,
            reason: "not_ready".into(),
            probability_ppt: None,
            reference_micros: None,
            spot_micros: None,
            sigma_ppt: None,
        };
        if self.paused {
            v.reason = "paused".into();
            return Ok(v);
        }
        if !m.quoting(self.now) {
            v.reason = "outside_quote_window".into();
            return Ok(v);
        }
        if !self.fresh(market) {
            v.reason = "paired_book_coverage".into();
            return Ok(v);
        }
        let r = self
            .references
            .get(&m.symbol)
            .ok_or(Error::Invalid("paired reference identity"))?;
        let points = |raw: &[(u64, i64)]| {
            raw.iter()
                .map(|(at_ms, price_micros)| s::Point {
                    at_ms: *at_ms,
                    price_micros: *price_micros,
                })
                .collect::<Vec<_>>()
        };
        match s::fair_value(&points(&r.spot), &points(&r.twap), m.start_s, 300, self.now) {
            Err(e) => v.reason = format!("{e:?}"),
            Ok(model) => {
                let b = self.book(market, Leg::Up)?;
                v.fair_value_ppt = Some(policy(s::shrink(
                    model.probability_ppt,
                    b.bid_pips.ok_or(Error::Invalid("paired bid"))?,
                    b.ask_pips.ok_or(Error::Invalid("paired ask"))?,
                    self.params_for_market(market)?.shrink_ppt,
                ))?);
                v.probability_ppt = Some(model.probability_ppt);
                v.reference_micros = Some(model.reference_micros);
                v.spot_micros = Some(model.spot_micros);
                v.sigma_ppt = Some(model.sigma_ppt);
                v.reason = "ready".into();
            }
        }
        Ok(v)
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
    fn push(&mut self, step: &mut Step, op: Op) -> Result<()> {
        self.apply_op(step.market, step.leg, &op)?;
        step.operations.push(op);
        Ok(())
    }
    fn propose(&mut self, step: &mut Step, mut spec: Spec, resize: bool) -> Result<()> {
        let m = self.market(spec.market)?;
        if self.execution.orders().len() >= ORDER_LIMIT
            || !spec
                .price_pips
                .is_multiple_of(self.venue(spec.market, spec.leg)?.tick_pips)
            || spec.ready_ms >= spec.expires_ms
        {
            step.reason.push_str(":execution_boundary");
            return Ok(());
        }
        let unit = self.unit(&spec)?;
        let free = self
            .execution_budget(spec.market)?
            .saturating_sub(8192)
            .max(0);
        let affordable = i64::try_from(
            (i128::from(free)
                .checked_mul(1_000_000_000_000)
                .and_then(|v| v.checked_div(i128::from(unit)))
                .ok_or(Error::Invalid("paired budget overflow"))?)
            .min(i128::from(i64::MAX)),
        )
        .map_err(|_| Error::Invalid("paired budget range"))?;
        let wanted = spec.qty_micros.min(affordable);
        let quantity = (wanted / 10_000)
            .checked_mul(10_000)
            .ok_or(Error::Invalid("paired quantity grid"))?;
        if quantity < m.min_qty_micros || (!resize && quantity != spec.qty_micros) {
            step.reason.push_str(":funding_or_size");
            return Ok(());
        }
        if quantity != spec.qty_micros {
            step.reason.push_str(":size_adapted");
        }
        spec.qty_micros = quantity;
        require(cost(quantity, unit)? <= free, "paired budget rounding")?;
        self.push(step, Op::Place { spec })
    }
    pub fn decide(&mut self) -> Result<Decisions> {
        let valuations = self
            .config
            .markets
            .iter()
            .map(|m| self.valuation(m.id))
            .collect::<Result<Vec<_>>>()?;
        self.valuations = valuations.clone();
        let mut steps = Vec::new();
        for v in &valuations {
            let m = self.market(v.market)?.clone();
            if self.paused || !m.quoting(self.now) {
                continue;
            }
            // The prior step's reservation or actual fill is visible to the next.
            for (taker, leg) in [
                (false, Leg::Up),
                (false, Leg::Down),
                (true, Leg::Up),
                (true, Leg::Down),
            ] {
                let context = s::Context {
                    market: m.id,
                    outcome: leg.outcome(),
                    now_ms: self.now,
                    fair_value_ppt: v.fair_value_ppt,
                    fair_value_at_ms: self.now,
                };
                let positions = self.positions()?;
                let reservations = self.reservations()?;
                let portfolio = s::Portfolio {
                    positions: &positions,
                    reservations: &reservations,
                    realized_micros: 0,
                };
                let book = self.book(m.id, leg)?;
                let old = self.active_id(m.id, leg, Kind::Maker);
                let mut step = Step {
                    market: m.id,
                    leg,
                    taker,
                    reason: String::new(),
                    operations: Vec::new(),
                };
                let expires_ms = m
                    .quote_end_s
                    .checked_mul(1000)
                    .ok_or(Error::Invalid("paired expiration"))?;
                if !taker {
                    let d = policy(s::maker(
                        context,
                        portfolio,
                        book,
                        self.params_for_market(m.id)?.maker(),
                        old,
                        expires_ms,
                    ))?;
                    step.reason = format!("{:?}", d.reason);
                    if let Some(c) = d.cancel {
                        self.push(
                            &mut step,
                            Op::Cancel {
                                id: c.id,
                                ready_ms: c.ready_ms,
                            },
                        )?;
                    }
                    if let Some(id) = d.keep {
                        self.push(&mut step, Op::Keep { id })?;
                    }
                    if let Some(q) = d.place {
                        let spec = Spec {
                            id: self.next_id,
                            market: m.id,
                            leg,
                            kind: Kind::Maker,
                            price_pips: q.price_pips,
                            qty_micros: q.qty_micros,
                            ready_ms: q.ready_ms,
                            expires_ms: q.expires_ms,
                        };
                        self.propose(&mut step, spec, true)?;
                    }
                } else {
                    let pending = self
                        .active_id(m.id, leg, Kind::WaitingTake)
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
                    let d = policy(s::taker(
                        context,
                        portfolio,
                        book,
                        self.params_for_market(m.id)?.taker(),
                        old,
                        pending,
                        self.venue(m.id, leg)?.taken,
                    ))?;
                    step.reason = format!("{:?}", d.reason);
                    if let Some(c) = d.cancel {
                        self.push(
                            &mut step,
                            Op::Cancel {
                                id: c.id,
                                ready_ms: c.ready_ms,
                            },
                        )?;
                    }
                    if let Some(id) = d.consume_pending {
                        self.push(&mut step, Op::Consume { id })?;
                    }
                    if let Some(proposal) = d.proposal {
                        let (kind, price_pips, qty_micros, ready_ms) = match proposal {
                            s::TakeProposal::Pending {
                                limit_pips,
                                qty_micros,
                                ready_ms,
                                ..
                            } => (Kind::WaitingTake, limit_pips, qty_micros, ready_ms),
                            s::TakeProposal::Fok {
                                limit_pips,
                                qty_micros,
                                ..
                            } => (Kind::Fok, limit_pips, qty_micros, self.now),
                        };
                        let spec = Spec {
                            id: self.next_id,
                            market: m.id,
                            leg,
                            kind,
                            price_pips,
                            qty_micros,
                            ready_ms,
                            expires_ms,
                        };
                        self.propose(&mut step, spec, kind != Kind::Fok)?;
                    }
                }
                steps.push(step);
            }
        }
        Ok(Decisions { valuations, steps })
    }
}
