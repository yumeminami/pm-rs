//! WVM signal policy on the authenticated owner's positions and working orders.
use super::runtime::cash;
use super::wvm_risk;
use crate::{
    model::Account,
    strategy_runtime::{
        config::{Leg, Market},
        Decisions, Kind, Op, Runtime, Spec, Step, Valuation,
    },
    Error, Result,
};
use pm_oms::strategy as s;
use pm_types::OrderType;

#[derive(Clone)]
pub(super) struct CachedCost {
    tokens: [pm_types::InstrumentId; 2],
    revisions: [u64; 2],
    acquisition: i64,
}
impl Account {
    #[cfg(unix)]
    pub(crate) fn wvm_plan_at(&self, id: u64) -> Option<u64> {
        let state = self.automation.as_ref()?;
        Some(state.orders.get(&id)?.spec.ready_ms)
    }

    #[cfg(unix)]
    pub(crate) fn wvm_maker_recheck_age(&self, id: u64, now: u64) -> Option<u64> {
        const MAKER_RECHECK_MS: u64 = 20;
        let spec = self.automation.as_ref()?.planned_spec(id)?;
        let age = now.checked_sub(spec.ready_ms)?;
        (spec.kind == Kind::Maker && age > MAKER_RECHECK_MS).then_some(age)
    }

    #[cfg(unix)]
    pub(crate) fn wvm_send_deadline(&self, id: u64) -> Option<u64> {
        let spec = self.automation.as_ref()?.planned_spec(id)?;
        Some(spec.ready_ms.saturating_add(250).min(spec.expires_ms))
    }

    /// The single owner keeps this book fixed across the Prepared WAL barrier.
    #[cfg(unix)]
    pub(crate) fn wvm_prepared_depth(&self, id: u64) -> Option<(s::Book, i64)> {
        let state = self.automation.as_ref()?;
        let plan = &state.orders.get(&id)?.spec;
        let book = state.book(plan.market, plan.leg).ok()?;
        let executable_buy = book
            .asks
            .iter()
            .take_while(|(price, _)| *price <= plan.price_pips)
            .try_fold(0i64, |sum, (_, shares)| sum.checked_add(*shares))?;
        Some((book.policy(), executable_buy))
    }

    fn wvm_opening_equity(&self, positions: &[s::Position]) -> Result<i64> {
        positions
            .iter()
            .try_fold(
                self.execution.book().settled_cash().micros(),
                |cash, position| cash.checked_add(position.cost_micros),
            )
            .ok_or(Error::Invalid("WVM equity overflow"))
    }

    #[cfg(unix)]
    pub(crate) fn wvm_loss_limit_reached(&self) -> Result<bool> {
        let state = self.automation_state()?;
        let Some(guard) = state
            .cycle
            .as_ref()
            .and_then(|c| c.policy.wvm_btc5.as_ref())
        else {
            return Ok(false);
        };
        if guard.paper_aligned() {
            return Ok(false);
        }
        let positions = self.strategy_positions()?;
        let reservations = self.strategy_reservations()?;
        wvm_risk::tripped(
            s::Portfolio {
                positions: &positions,
                reservations: &reservations,
                realized_micros: self
                    .wvm_opening_equity(&positions)?
                    .saturating_sub(self.opening.cash),
            },
            guard,
        )
    }

    #[cfg(unix)]
    pub(crate) fn wvm_waiting_for_resolution(&self) -> Result<bool> {
        let state = self.automation_state()?;
        let cycle = state
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("WVM resolution cycle"))?;
        Ok(self.strategy_positions()?.iter().any(|position| {
            position.cost_micros > 0
                && cycle
                    .markets
                    .get(&position.market)
                    .is_none_or(|market| market.resolution.is_none())
        }))
    }

    pub(super) fn decide_wvm_btc5(&mut self) -> Result<Decisions> {
        self.decide_wvm_versioned(false)
    }

    pub(crate) fn wvm_position_current(&self, id: u64) -> Result<bool> {
        let state = self.automation_state()?;
        let plan = state
            .orders
            .get(&id)
            .ok_or(Error::Invalid("missing WVM plan"))?;
        let Some(previous) = plan.position_at_plan else {
            return Ok(true);
        };
        Ok(previous == self.wvm_market_position(state.market(plan.spec.market)?)?)
    }

    fn wvm_market_position(&self, market: &Market) -> Result<[(i64, u64); 2]> {
        let inventory = |leg| -> Result<(i64, u64)> {
            let instrument = market.token(leg)?;
            let book = self.execution.book();
            Ok((
                book.ledger(instrument)?.inventory()?.micros(),
                book.inventory_revision(instrument),
            ))
        };
        Ok([inventory(Leg::Up)?, inventory(Leg::Down)?])
    }

    fn wvm_positions(&mut self) -> Result<Vec<s::Position>> {
        let mut costs = std::collections::BTreeMap::new();
        let state = self.automation_state()?;
        let mut positions = Vec::with_capacity(state.config.markets.len());
        for market in &state.config.markets {
            let tokens = [market.token(Leg::Up)?, market.token(Leg::Down)?];
            let holdings = self.wvm_market_position(market)?;
            let revisions = holdings.map(|(_, revision)| revision);
            let acquisition = match state.wvm_costs.get(&market.id) {
                Some(row) if row.tokens == tokens && row.revisions == revisions => row.acquisition,
                _ => self.automation_acquisition_cost(&tokens)?,
            };
            costs.insert(
                market.id,
                CachedCost {
                    tokens,
                    revisions,
                    acquisition,
                },
            );
            positions.push(self.wvm_risk_position(
                market,
                s::Position {
                    market: market.id,
                    up_micros: holdings[0].0,
                    down_micros: holdings[1].0,
                    cost_micros: self.remaining_automation_cost(&tokens, acquisition)?,
                },
            )?);
        }
        self.automation_mut()?.wvm_costs = costs;
        #[cfg(test)]
        crate::require(
            positions == self.strategy_positions()?,
            "cached WVM positions differ",
        )?;
        Ok(positions)
    }

    pub(super) fn decide_wvm_versioned(&mut self, versioned: bool) -> Result<Decisions> {
        let valuations = self.valuations()?;
        // Position and acquisition cost are fixed throughout a single-owner
        // decision. Reservations change after each operation and stay current.
        let positions = versioned.then(|| self.wvm_positions()).transpose()?;
        let positions = positions.as_deref();
        let mut steps = Vec::new();
        for value in &valuations {
            let market = self.automation_state()?.market(value.market)?.clone();
            let position = if versioned {
                Some(self.wvm_market_position(&market)?)
            } else {
                None
            };
            let mut retry_origins = Vec::new();
            if versioned {
                let stale: Vec<_> = self
                    .automation_state()?
                    .orders
                    .iter()
                    .filter_map(|(id, plan)| {
                        (plan.spec.market == market.id
                            && plan.position_at_plan != position
                            && self
                                .execution
                                .orders()
                                .get(id)
                                .is_some_and(|o| o.unsigned && o.core().active()))
                        .then_some((
                            *id,
                            plan.spec.leg,
                            plan.spec.kind,
                            plan.spec.price_pips,
                            plan.opportunity_ms,
                        ))
                    })
                    .collect();
                for (id, leg, kind, price, origin) in stale {
                    let taker = kind == Kind::ShareTake;
                    retry_origins.push((leg, kind, price, origin));
                    let ready_ms = self
                        .automation_state()?
                        .now
                        .checked_add(s::LATENCY_MS)
                        .ok_or(Error::Invalid("WVM cancel time"))?;
                    self.btc5_step(
                        &mut steps,
                        market.id,
                        leg,
                        taker,
                        "wvm_position_changed",
                        Op::Cancel { id, ready_ms },
                    )?;
                }
            }
            // Match the Paper policy's risk reservation order across lanes.
            for role in [s::PaperRole::Maker, s::PaperRole::Taker] {
                for leg in [Leg::Up, Leg::Down] {
                    let start = steps.len();
                    self.plan_wvm_lane(&market, value, role, leg, positions, &mut steps)?;
                    if versioned {
                        for op in steps.iter().skip(start).flat_map(|step| &step.operations) {
                            if let Op::Place { spec } = op {
                                let book = self.automation_state()?.book(market.id, leg)?;
                                let opportunity = retry_origins
                                    .iter()
                                    .find_map(|(side, kind, price, origin)| {
                                        (*side == leg
                                            && *kind == spec.kind
                                            && *price == spec.price_pips)
                                            .then_some(*origin)
                                            .flatten()
                                    })
                                    .or(book.received_ms);
                                let plan = self
                                    .automation_mut()?
                                    .orders
                                    .get_mut(&spec.id)
                                    .ok_or(Error::Invalid("missing new WVM plan"))?;
                                plan.position_at_plan = position;
                                plan.opportunity_ms = opportunity;
                            }
                        }
                    }
                }
            }
        }
        Ok(Decisions { valuations, steps })
    }

    fn plan_wvm_lane(
        &mut self,
        market: &Market,
        value: &Valuation,
        role: s::PaperRole,
        leg: Leg,
        positions: Option<&[s::Position]>,
        steps: &mut Vec<Step>,
    ) -> Result<()> {
        let state = self.automation_state()?;
        let now = state.now;
        let taker = role == s::PaperRole::Taker;
        let kind = if taker { Kind::ShareTake } else { Kind::Maker };
        for (id, plan) in &state.orders {
            if plan.spec.market != market.id || plan.spec.leg != leg || plan.spec.kind != kind {
                continue;
            }
            let order = self
                .execution
                .orders()
                .get(id)
                .ok_or(Error::Invalid("WVM owned order"))?;
            if !order.core().active() && cash(order)? == 0 {
                continue;
            }
            if plan.cancel_requested || !order.core().active() {
                return Ok(());
            }
            let remaining = plan.spec.qty_micros.saturating_sub(order.executed().gross);
            // An active marketable GTC can rest after a partial or zero immediate fill.
            // Request cancellation after submission. Keep its hold until reconciliation.
            if (!taker || order.unsigned)
                && self.wvm_matches(&plan.spec, value, now, *id, remaining, positions)?
            {
                return Ok(());
            }
            let op = Op::Cancel {
                id: *id,
                ready_ms: now
                    .checked_add(s::LATENCY_MS)
                    .ok_or(Error::Invalid("WVM cancel time"))?,
            };
            return self.btc5_step(steps, market.id, leg, taker, "wvm_cancel_and_reconcile", op);
        }

        if self.execution.orders().len() >= 512
            || !self.cycle_window(market.id, leg, OrderType::Gtc)
        {
            return Ok(());
        }
        let Some(action) = self.wvm_action(market, value, role, leg, now, None, positions)? else {
            return Ok(());
        };
        let Some(spec) = self.wvm_spec(market, leg, kind, &action, positions)? else {
            return Ok(());
        };
        self.btc5_step(
            steps,
            market.id,
            leg,
            taker,
            action.reason,
            Op::Place { spec },
        )
    }

    fn wvm_spec(
        &self,
        market: &Market,
        leg: Leg,
        kind: Kind,
        action: &s::PaperAction,
        positions: Option<&[s::Position]>,
    ) -> Result<Option<Spec>> {
        let state = self.automation_state()?;
        let mut spec = Spec {
            id: state.next_id,
            market: market.id,
            leg,
            kind,
            price_pips: action.price_pips,
            qty_micros: action.size_micros,
            ready_ms: state.now,
            expires_ms: market
                .quote_end_s
                .checked_mul(1000)
                .ok_or(Error::Invalid("WVM expiry"))?,
        };
        let budget = self.strategy_budget_with_positions(market.id, leg, positions)?;
        let unit = self.strategy_unit(&spec)?;
        spec.qty_micros = spec.qty_micros.min(wvm_risk::affordable(budget, unit)?);
        spec.qty_micros = spec.qty_micros.saturating_sub(spec.qty_micros % 10_000);
        Ok((spec.qty_micros >= market.min_qty_micros).then_some(spec))
    }

    /// Pre-sign only a bounded next-slot Maker candidate per outcome. The
    /// artificial value discovers the passive price ceiling, never a signal.
    #[cfg(unix)]
    pub(crate) fn wvm_presign_candidates(&self) -> Result<Vec<crate::model::Input>> {
        let state = self.automation_state()?;
        let Some(slot) = state
            .cycle
            .as_ref()
            .and_then(|cycle| cycle.policy.presign_timestamp(state.now))
            .and_then(|slot| slot.checked_add(1_000))
        else {
            return Ok(Vec::new());
        };
        let Some(market) = state.config.markets.iter().find(|market| {
            market.quoting(state.now) && market.quoting(slot) && state.fresh(market.id)
        }) else {
            return Ok(Vec::new());
        };
        let mut candidates = Vec::with_capacity(2);
        for leg in [Leg::Up, Leg::Down] {
            if !self.cycle_window(market.id, leg, OrderType::Gtc) {
                continue;
            }
            let value = Valuation {
                market: market.id,
                fair_value_ppt: Some(if leg == Leg::Up { 1_000_000_000_000 } else { 0 }),
                reason: String::new(),
                probability_ppt: None,
                reference_micros: None,
                spot_micros: None,
                sigma_ppt: None,
            };
            if let Some(action) = self.wvm_action(
                market,
                &value,
                s::PaperRole::Maker,
                leg,
                state.now,
                None,
                None,
            )? {
                if let Some(spec) = self.wvm_spec(market, leg, Kind::Maker, &action, None)? {
                    let (input, _, _) = self.strategy_order_terms(&spec, Some(slot))?;
                    candidates.push(input);
                }
            }
        }
        Ok(candidates)
    }

    pub(super) fn wvm_matches(
        &self,
        spec: &Spec,
        value: &Valuation,
        now: u64,
        id: u64,
        remaining: i64,
        positions: Option<&[s::Position]>,
    ) -> Result<bool> {
        let market = self.automation_state()?.market(spec.market)?;
        let role = if spec.kind == Kind::Maker {
            s::PaperRole::Maker
        } else {
            s::PaperRole::Taker
        };
        Ok(self
            .wvm_action(market, value, role, spec.leg, now, Some(id), positions)?
            .is_some_and(|action| {
                action.price_pips == spec.price_pips && action.size_micros >= remaining
            }))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Explicit market lane and reservation context"
    )]
    fn wvm_action(
        &self,
        market: &Market,
        value: &Valuation,
        role: s::PaperRole,
        leg: Leg,
        now: u64,
        exclude: Option<u64>,
        positions: Option<&[s::Position]>,
    ) -> Result<Option<s::PaperAction>> {
        let state = self.automation_state()?;
        let start = market
            .start_s
            .checked_mul(1000)
            .ok_or(Error::Invalid("WVM round start"))?;
        if now < start
            || !market.quoting(now)
            || !state.fresh(market.id)
            || state.paused
            || self.alarm
            || self.financial_pending()
            || value.fair_value_ppt.is_none()
        {
            return Ok(None);
        }
        let full_book = state.book(market.id, leg)?;
        let Some(book_at) = full_book.at else {
            return Ok(None);
        };
        let book = full_book.policy();
        let mut taker_taken = false;
        if role == s::PaperRole::Taker {
            for (id, order) in &state.orders {
                if order.spec.market == market.id
                    && order.spec.leg == leg
                    && order.spec.kind == Kind::ShareTake
                    && Some(*id) != exclude
                {
                    let order = self
                        .execution
                        .orders()
                        .get(id)
                        .ok_or(Error::Invalid("WVM taker identity"))?;
                    taker_taken |= order.executed().gross > 0 || order.executed().reversed > 0;
                }
            }
        }
        let params = state.params_for_market(market.id)?;
        let fresh;
        let positions = match positions {
            Some(p) => p,
            None => {
                fresh = self.strategy_positions()?;
                &fresh
            }
        };
        let reservations = self
            .strategy_reservations()?
            .into_iter()
            .filter(|r| Some(r.id) != exclude)
            .collect::<Vec<_>>();
        let unspent_and_invested_cash = self.wvm_opening_equity(positions)?;
        let profile = s::PaperMmProfile {
            strategy: s::PaperMmStrategy::Wvm,
            wvm_start_ms: Some(0),
            delta_ppt: params.delta_ppt,
            min_maker_edge_ppt: params.maker_edge_ppt,
            min_taker_edge_ppt: params.taker_edge_ppt,
            base_qty_micros: params.base_qty_micros,
            initial_cash_micros: unspent_and_invested_cash.max(0),
            limits: params.limits(),
        };
        let lane = s::PaperMmLane {
            context: s::Context {
                market: market.id,
                outcome: leg.outcome(),
                now_ms: now,
                fair_value_ppt: value.fair_value_ppt,
                fair_value_at_ms: state.now,
            },
            book,
            bbo_at_ms: book_at.min(full_book.received_ms.unwrap_or(book_at)),
            tick_pips: market.tick_pips,
            minimum_micros: market.min_qty_micros,
            fee_rate_ppm: u32::try_from(params.fee_rate_ppt / 1_000_000)
                .map_err(|_| Error::Invalid("WVM fee rate"))?,
            credits_micros: 0,
            elapsed_ms: now.saturating_sub(start),
            taker_taken,
        };
        let portfolio = s::Portfolio {
            positions,
            reservations: &reservations,
            realized_micros: 0,
        };
        let action = s::paper_mm_signal(lane, profile, portfolio, role)
            .map_err(|_| Error::Invalid("WVM signal inputs"))?;
        let Some(mut action) = action else {
            return Ok(None);
        };
        if role == s::PaperRole::Taker {
            action.size_micros = action.size_micros.min(book.ask_size_micros.unwrap_or(0));
        }
        if let Some(guard) = state
            .cycle
            .as_ref()
            .and_then(|c| c.policy.wvm_btc5.as_ref())
            .filter(|guard| !guard.paper_aligned())
        {
            let holding_risk = s::Portfolio {
                realized_micros: unspent_and_invested_cash.saturating_sub(self.opening.cash),
                ..portfolio
            };
            let budget = wvm_risk::room(holding_risk, guard, market.id, leg.outcome())?;
            let unit = wvm_risk::unit(action.price_pips, role, lane.fee_rate_ppm)?;
            action.size_micros = action.size_micros.min(wvm_risk::affordable(budget, unit)?);
        }
        action.size_micros = action
            .size_micros
            .saturating_sub(action.size_micros % 10_000);
        Ok((action.size_micros >= market.min_qty_micros).then_some(action))
    }
}
