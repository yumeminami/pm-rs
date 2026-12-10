//! The second shared-policy adapter reads the real account, never paper fills.
//! Unsigned reservations upgrade in place; sent holds wait for exchange evidence.
//! R12: placement exceeds 100 lines to keep validation, exact input construction
//! and the single account insertion in one auditable transaction, before publish.
use super::signals::Planned;
use crate::{
    model::{bounded_notional, Account, Input, Order, OrderData},
    require,
    strategy_runtime::{self as shared, config::Leg, Kind, Lane, Op, Runtime, Spec, Valuation},
    Error, Result,
};
use pm_oms::strategy as s;
use pm_risk::{Hold, OrderRisk};
use pm_types::{Micros, Price};

fn plus(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("automation money overflow"))
}
pub(super) fn cash(order: &Order) -> Result<i64> {
    match order.hold()? {
        Hold::Cash(n) => Ok(n.micros()),
        _ => Err(Error::Invalid("automation buy-only order")),
    }
}
fn decimal(n: i64) -> String {
    format!("{}.{:06}", n / 1_000_000, n % 1_000_000)
}
impl Account {
    pub fn automation_preparable(&self, input: &Input) -> Result<()> {
        let state = self.automation_state()?;
        let planned = state
            .orders
            .get(&input.id)
            .ok_or(Error::Invalid("unplanned strategy Prepared"))?;
        require(
            planned.spec.kind != Kind::WaitingTake && !planned.cancel_requested,
            "local-only strategy reservation",
        )
    }
    pub fn automation_sendable(&self, input: &Input, now: u64) -> Result<()> {
        let state = self.automation_state()?;
        let plan = state
            .orders
            .get(&input.id)
            .ok_or(Error::Invalid("automation dispatch metadata"))?;
        let order = self
            .execution
            .orders()
            .get(&input.id)
            .ok_or(Error::Invalid("automation dispatch identity"))?;
        require(
            order.unsigned
                && order.core().active()
                && order.input == *input
                && !plan.cancel_requested
                && plan.spec.kind != Kind::WaitingTake
                && !state.paused
                && state.fresh(plan.spec.market)
                && self
                    .runtime
                    .as_ref()
                    .is_none_or(|r| !r.paused && !r.cancel_all)
                && now >= plan.spec.ready_ms
                && now >= state.now
                && now.saturating_sub(state.now) <= 2000
                && state.market(plan.spec.market)?.quoting(now)
                && (plan.spec.kind == Kind::ShareHedge
                    || state
                        .decisions
                        .valuations
                        .iter()
                        .any(|v| v.market == plan.spec.market && v.fair_value_ppt.is_some())),
            "automation dispatch held",
        )?;
        for leg in [Leg::Up, Leg::Down] {
            require(
                state
                    .book(plan.spec.market, leg)?
                    .at
                    .is_some_and(|at| at <= now && now.saturating_sub(at) <= 2000),
                "automation dispatch stale book",
            )?;
        }
        if plan.spec.kind == Kind::ShareHedge {
            require(
                self.hedge_matches(&plan.spec, now, Some(input.id))?,
                "BTC5 hedge changed before dispatch",
            )?;
        } else if state.config.wvm_btc5() {
            require(
                self.wvm_position_current(input.id)?,
                "WVM position changed since plan",
            )?;
            let book = state.book(plan.spec.market, plan.spec.leg)?;
            let book_ms = book
                .at
                .zip(book.received_ms.or(book.at))
                .map(|(source, receipt)| source.min(receipt));
            require(
                book_ms.is_some_and(|at| at <= now && now - at <= 250),
                "WVM dispatch stale depth",
            )?;
            let executable = if plan.spec.kind == Kind::Maker {
                book.asks
                    .first()
                    .is_some_and(|(ask, _)| plan.spec.price_pips < *ask)
            } else {
                book.asks
                    .iter()
                    .take_while(|(ask, _)| *ask <= plan.spec.price_pips)
                    .try_fold(0_i64, |qty, (_, level)| qty.checked_add(*level))
                    .is_some_and(|qty| qty >= plan.spec.qty_micros)
            };
            require(executable, "WVM dispatch price or size changed")?;
            let value = state
                .decisions
                .valuations
                .iter()
                .find(|value| value.market == plan.spec.market)
                .ok_or(Error::Invalid("WVM dispatch valuation"))?;
            require(
                self.wvm_matches(&plan.spec, value, now, input.id, plan.spec.qty_micros, None)?,
                "WVM order changed before dispatch",
            )?;
        } else if self.btc5_trial().is_some() {
            let book = state.book(plan.spec.market, plan.spec.leg)?.policy();
            require(
                book.ask_pips.is_some_and(|ask| plan.spec.price_pips < ask),
                "BTC5 Maker crosses current book",
            )?;
        }
        self.check_cycle_order(input, now)
    }
    pub(crate) fn automation_cancellation(&self) -> Result<Option<u64>> {
        let state = self.automation_state()?;
        for (id, plan) in &state.orders {
            let order = self
                .execution
                .orders()
                .get(id)
                .ok_or(Error::Invalid("automation dispatch order"))?;
            if plan.cancel_requested
                && !order.verify_match
                && !order.unsigned
                && !order.terminal()
                && order.cancel_request.is_none()
                && pm_oms::apply(Some(order.state()), pm_oms::OrderEvent::CancelCommitted).is_ok()
            {
                return Ok(Some(*id));
            }
        }
        Ok(None)
    }
    pub fn automation_action(&self) -> Result<Option<(u64, bool)>> {
        self.automation_action_at(self.automation_state()?.now)
    }
    pub(crate) fn automation_action_at(&self, now: u64) -> Result<Option<(u64, bool)>> {
        if let Some(id) = self.automation_cancellation()? {
            return Ok(Some((id, true)));
        }
        for (id, order) in self.execution.orders() {
            if order.unsigned
                && order.core().active()
                && self.automation_sendable(&order.input, now).is_ok()
            {
                return Ok(Some((*id, false)));
            }
        }
        Ok(None)
    }
    pub(super) fn strategy_positions(&self) -> Result<Vec<s::Position>> {
        self.automation_state()?
            .config
            .markets
            .iter()
            .map(|m| {
                let up = m.token(Leg::Up)?;
                let down = m.token(Leg::Down)?;
                let cost = self.automation_open_cost(&[up, down])?;
                self.wvm_risk_position(
                    m,
                    s::Position {
                        market: m.id,
                        up_micros: self.execution.book().ledger(up)?.inventory()?.micros(),
                        down_micros: self.execution.book().ledger(down)?.inventory()?.micros(),
                        cost_micros: cost,
                    },
                )
            })
            .collect()
    }
    pub(super) fn strategy_reservations(&self) -> Result<Vec<s::Reservation>> {
        let state = self.automation_state()?;
        let mut result = Vec::new();
        for (id, order) in self.execution.orders() {
            let plan = state
                .orders
                .get(id)
                .ok_or(Error::Invalid("unowned automation order"))?;
            if cash(order)? == 0 {
                continue;
            }
            let remaining = plan
                .spec
                .qty_micros
                .saturating_sub(order.executed().gross)
                .max(0);
            if remaining > 0 {
                result.push(s::Reservation {
                    id: *id,
                    market: plan.spec.market,
                    outcome: plan.spec.leg.outcome(),
                    remaining_micros: remaining,
                    unit_cost_ppt: if plan.spec.kind == Kind::ShareTake {
                        self.strategy_unit(&plan.spec)?.min(1_000_000_000_000)
                    } else {
                        self.strategy_unit(&plan.spec)?
                    },
                    cancel_ready_ms: None,
                });
            }
        }
        Ok(result)
    }
    pub(super) fn strategy_unit(&self, spec: &Spec) -> Result<i64> {
        plus(
            i64::from(spec.price_pips)
                .checked_mul(100_000_000)
                .ok_or(Error::Invalid("automation unit"))?,
            if spec.kind == Kind::Maker {
                0
            } else if spec.kind == Kind::ShareHedge {
                let rate = self
                    .btc5_trial()
                    .ok_or(Error::Invalid("BTC5 hedge policy"))?
                    .fee_rate_ppm;
                i64::from(rate)
                    .checked_mul(i64::from(spec.price_pips.max(5000)))
                    .and_then(|v| v.checked_mul(100))
                    .ok_or(Error::Invalid("BTC5 hedge fee bound"))?
            } else if spec.kind == Kind::ShareTake {
                let rate = self.automation_state()?.config.params.fee_rate_ppt / 1_000_000;
                super::wvm_risk::unit(
                    spec.price_pips,
                    s::PaperRole::Taker,
                    u32::try_from(rate).map_err(|_| Error::Invalid("WVM taker fee rate"))?,
                )?
                .checked_sub(i64::from(spec.price_pips).saturating_mul(100_000_000))
                .ok_or(Error::Invalid("WVM taker fee overflow"))?
            } else {
                shared::fee_unit(
                    self.automation_state()?
                        .params_for_market(spec.market)?
                        .fee_rate_ppt,
                    spec.price_pips,
                )?
            },
        )
    }
    pub(super) fn strategy_budget(&self, market: u64, leg: Leg) -> Result<i64> {
        self.strategy_budget_with_positions(market, leg, None)
    }
    pub(super) fn strategy_budget_with_positions(
        &self,
        market: u64,
        leg: Leg,
        positions: Option<&[s::Position]>,
    ) -> Result<i64> {
        let state = self.automation_state()?;
        let instrument = state.market(market)?.token(leg)?;
        let params = state.params_for_market(market)?;
        let asset = self.instrument(instrument)?;
        if asset.balances.is_none()
            || asset.authorizations.is_none()
            || self.alarm
            || self.financial_pending()
            || !self.clock_ready()
            || !self.market_ready_for(instrument)?
        {
            return Ok(0);
        }
        let free = self
            .authorization_budget_for(instrument)?
            .map_or(0, |b| b.cash);
        let fresh;
        let positions = match positions {
            Some(p) => p,
            None => {
                fresh = self.strategy_positions()?;
                &fresh
            }
        };
        let local = positions
            .iter()
            .find(|p| p.market == market)
            .ok_or(Error::Invalid("automation cost market"))?;
        let total = positions
            .iter()
            .try_fold(0, |sum, p| plus(sum, p.cost_micros))?;
        let mut local_hold = 0;
        let mut total_hold = 0;
        for (id, order) in self.execution.orders() {
            let hold = cash(order)?;
            total_hold = plus(total_hold, hold)?;
            if state
                .orders
                .get(id)
                .is_some_and(|o| o.spec.market == market)
            {
                local_hold = plus(local_hold, hold)?;
            }
        }
        Ok(free
            .min(
                params
                    .market_cost_micros
                    .saturating_sub(plus(local.cost_micros, local_hold)?),
            )
            .min(
                params
                    .total_cost_micros
                    .saturating_sub(plus(total, total_hold)?),
            )
            .max(0))
    }
    pub(super) fn cancel_automation_order(&mut self, id: u64) -> Result<()> {
        let order = self
            .execution
            .order_mut(&id)
            .ok_or(Error::Invalid("automation cancel order"))?;
        if order.unsigned {
            order.cancel_confirmed()?;
        }
        self.automation_mut()?
            .orders
            .get_mut(&id)
            .ok_or(Error::Invalid("automation cancel metadata"))?
            .cancel_requested = true;
        Ok(())
    }
    pub(crate) fn strategy_order_terms(
        &self,
        spec: &Spec,
        anticipated_slot: Option<u64>,
    ) -> Result<(Input, [u8; 32], i64)> {
        let state = self.automation_state()?;
        let market = state.market(spec.market)?;
        let btc5 = self.btc5_trial().is_some();
        let hedge = spec.kind == Kind::ShareHedge;
        let wvm = state.config.wvm_btc5();
        let share_take = spec.kind == Kind::ShareTake;
        require(
            if wvm {
                matches!(spec.kind, Kind::Maker | Kind::ShareTake)
            } else {
                !share_take
                    && (!hedge || btc5)
                    && (!btc5 || matches!(spec.kind, Kind::Maker | Kind::ShareHedge))
            },
            "automation order policy",
        )?;
        if hedge {
            require(
                self.hedge_matches(spec, state.now, None)?,
                "BTC5 hedge changed before reservation",
            )?;
        }
        require(
            spec.id == state.next_id
                && self.execution.orders().len() < 512
                && !state.paused
                && state.fresh(spec.market)
                && market.quoting(state.now)
                && spec.qty_micros >= market.min_qty_micros
                && spec.qty_micros % 10_000 == 0
                && spec.expires_ms
                    == market
                        .quote_end_s
                        .checked_mul(1000)
                        .ok_or(Error::Invalid("automation expiry"))?
                && spec.ready_ms
                    == if btc5 || wvm || spec.kind == Kind::Fok {
                        state.now
                    } else {
                        state
                            .now
                            .checked_add(s::LATENCY_MS)
                            .ok_or(Error::Invalid("automation ready time"))?
                    }
                && spec.ready_ms < spec.expires_ms,
            "automation order boundary",
        )?;
        let budget_limits = state.budget_for_market(spec.market)?;
        require(
            self.identity.protocol_version != 3
                || matches!(spec.kind, Kind::Maker | Kind::ShareHedge | Kind::ShareTake)
                || budget_limits.is_some(),
            "budget FOK requires explicit risk profile",
        )?;
        require(
            self.cycle_window(
                spec.market,
                spec.leg,
                match spec.kind {
                    Kind::Maker if btc5 || wvm => pm_types::OrderType::Gtc,
                    Kind::Maker => pm_types::OrderType::Gtd,
                    Kind::ShareHedge | Kind::ShareTake => pm_types::OrderType::Gtc,
                    _ => pm_types::OrderType::Fok,
                },
            ),
            "automation cycle order held",
        )?;
        let instrument = market.token(spec.leg)?;
        let asset = self.instrument(instrument)?;
        let tick = asset
            .market
            .as_ref()
            .map(|m| m.meta().map(|m| m.tick))
            .transpose()?
            .unwrap_or(asset.tick);
        pm_types::price_on_market_tick(Price::new(spec.price_pips), tick)?;
        let budget = budget_limits
            .filter(|_| !matches!(spec.kind, Kind::Maker | Kind::ShareHedge | Kind::ShareTake))
            .map(|limits| {
                limits
                    .plan(
                        spec.qty_micros,
                        spec.price_pips,
                        tick.pips(),
                        market.min_qty_micros,
                    )?
                    .ok_or(Error::Invalid("automation budget amount"))
            })
            .transpose()?;
        let cap = match &budget {
            Some(plan) => plan.hold,
            None => plus(
                shared::cost(spec.qty_micros, self.strategy_unit(spec)?)?,
                if btc5 || wvm { 0 } else { 8192 },
            )?,
        };
        require(
            cap <= self.strategy_budget(spec.market, spec.leg)?,
            "automation unfunded order",
        )?;
        let current_slot = state
            .cycle
            .as_ref()
            .and_then(|cycle| cycle.policy.presign_timestamp(state.now));
        require(
            anticipated_slot.is_none()
                || anticipated_slot == current_slot.and_then(|slot| slot.checked_add(1_000)),
            "automation anticipated signing slot",
        )?;
        let slot = anticipated_slot.or(current_slot);
        let digest = if let Some(slot) = slot {
            let mut terms = spec.clone();
            terms.ready_ms = slot;
            pm_codec::sha256(&serde_json::to_vec(&(
                "wvm-order-slot-v1",
                state.namespace,
                terms,
            ))?)
        } else {
            pm_codec::sha256(&serde_json::to_vec(&(
                "automation-order-v1",
                state.namespace,
                spec,
            ))?)
        };
        let salt = u64::from_le_bytes(
            digest
                .get(..8)
                .ok_or(Error::Invalid("automation salt"))?
                .try_into()
                .map_err(|_| Error::Invalid("automation salt width"))?,
        );
        let salt = state
            .cycle
            .as_ref()
            .map_or(salt, |cycle| cycle.policy.order_salt(salt));
        let input = Input {
            id: spec.id,
            token: if spec.leg == Leg::Up {
                market.up.clone()
            } else {
                market.down.clone()
            },
            side: "BUY".into(),
            price: format!("0.{:04}", spec.price_pips),
            size: if budget.is_some() {
                String::new()
            } else {
                decimal(spec.qty_micros)
            },
            buy_budget: budget.as_ref().map(|plan| crate::model::BuyBudgetInput {
                version: 1,
                cash: decimal(plan.budget.cash().micros()),
                tick: format!("0.{:04}", tick.pips()),
            }),
            order_type: match spec.kind {
                Kind::Maker if btc5 || wvm => "GTC",
                Kind::Maker => "GTD",
                Kind::ShareHedge | Kind::ShareTake => "GTC",
                _ => "FOK",
            }
            .into(),
            post_only: spec.kind == Kind::Maker,
            expiration: if spec.kind == Kind::Maker && !btc5 && !wvm {
                if state.cycle.is_some() {
                    market
                        .start_s
                        .checked_add(360)
                        .ok_or(Error::Invalid("automation wire expiration"))?
                } else {
                    spec.expires_ms / 1000
                }
            } else {
                0
            },
            salt,
            timestamp_ms: slot.unwrap_or(state.now),
            cash_fee_cap: if let Some(plan) = &budget {
                plan.fee_cap
            } else {
                cap.checked_sub(bounded_notional(
                    Price::new(spec.price_pips),
                    spec.qty_micros,
                    true,
                )?)
                .ok_or(Error::Invalid("automation fee cap"))?
            },
            share_fee_cap: 0,
        };
        let intent = input.intent()?;
        self.identity.positions()?.check_intent(intent)?;
        Ok((input, digest, cap))
    }

    fn strategy_place(&mut self, spec: &Spec) -> Result<()> {
        let (input, digest, cap) = self.strategy_order_terms(spec, None)?;
        let intent = input.intent()?;
        let next_id = spec
            .id
            .checked_add(1)
            .ok_or(Error::Invalid("automation id exhaustion"))?;
        self.execution.insert(Order::new(
            OrderRisk::cash_ceiling(intent, Micros::new(cap))?,
            OrderData {
                verify_match: false,
                last_match_seq: None,
                unsigned: true,
                owner_ref: self.opening.clob.as_ref().map_or_else(
                    || crate::wire::OWNER.into(),
                    |b| hex::encode(b.owner_sha256),
                ),
                prepared_request: None,
                cancel_request: None,
                identity: self.identity,
                input,
                intent,
                hash: digest,
                reservation: None,
                version: self.opening.version,
                receipt_source: None,
                discovery: crate::discovery::DiscoveryState::default(),
            },
        )?)?;
        let state = self.automation_mut()?;
        state.orders.insert(
            spec.id,
            Planned {
                spec: spec.clone(),
                cancel_requested: false,
                position_at_plan: None,
                opportunity_ms: None,
            },
        );
        state.next_id = next_id;
        Ok(())
    }
    pub(crate) fn market_valuations(&self, paused: bool) -> Result<Vec<Valuation>> {
        let state = self.automation_state()?;
        state
            .config
            .markets
            .iter()
            .map(|m| {
                let held = if paused {
                    Some("paused")
                } else if !m.quoting(state.now) {
                    Some("outside_quote_window")
                } else if !state.fresh(m.id) {
                    Some("paired_book_coverage")
                } else {
                    None
                };
                let r = state
                    .references
                    .get(&m.symbol)
                    .ok_or(Error::Invalid("automation reference"))?;
                shared::valuation(
                    m,
                    state.now,
                    state.params_for_market(m.id)?.shrink_ppt,
                    &r.spot,
                    &r.twap,
                    state.book(m.id, Leg::Up)?.policy(),
                    held,
                )
            })
            .collect()
    }
}
impl Runtime for Account {
    fn valuations(&mut self) -> Result<Vec<Valuation>> {
        let paused = self.automation_state()?.paused
            || self
                .runtime
                .as_ref()
                .is_some_and(|r| r.paused || r.cancel_all);
        self.market_valuations(paused)
    }
    fn lane(&self, market: u64, leg: Leg) -> Result<Option<Lane>> {
        let state = self.automation_state()?;
        let m = state.market(market)?;
        if state.paused
            || !m.quoting(state.now)
            || self
                .runtime
                .as_ref()
                .is_some_and(|r| r.paused || r.cancel_all)
        {
            return Ok(None);
        }
        let active = |kind| {
            state
                .orders
                .iter()
                .find(|(id, p)| {
                    p.spec.market == market
                        && p.spec.leg == leg
                        && p.spec.kind == kind
                        && !p.cancel_requested
                        && self
                            .execution
                            .orders()
                            .get(id)
                            .is_some_and(|o| o.core().active())
                })
                .map(|(id, _)| *id)
        };
        let pending = active(Kind::WaitingTake)
            .map(|id| {
                let p = state
                    .orders
                    .get(&id)
                    .ok_or(Error::Invalid("automation pending order"))?;
                Ok::<_, Error>(s::PendingTake {
                    reservation_id: id,
                    limit_pips: p.spec.price_pips,
                    ready_ms: p.spec.ready_ms,
                })
            })
            .transpose()?;
        let budget_taker = state.budget_for_market(market)?;
        let mut taken =
            budget_taker.is_some() && state.budget_taken.contains(&m.token(leg)?.bytes());
        for (id, p) in &state.orders {
            if p.spec.market == market && p.spec.leg == leg && p.spec.kind == Kind::Fok {
                let o = self
                    .execution
                    .orders()
                    .get(id)
                    .ok_or(Error::Invalid("automation taker order"))?;
                taken |= o.executed().gross > 0
                    || o.executed().reversed > 0
                    || (budget_taker.is_some() && cash(o)? > 0);
            }
        }
        let asset = self.instrument(m.token(leg)?)?;
        Ok(Some(Lane {
            market: m.clone(),
            now: state.now,
            params: state.params_for_market(market)?,
            positions: self.strategy_positions()?,
            reservations: self.strategy_reservations()?,
            book: state.book(market, leg)?.policy(),
            old_maker: active(Kind::Maker),
            pending,
            taken,
            next_id: state.next_id,
            tick_pips: asset
                .market
                .as_ref()
                .map(|m| m.meta().map(|m| m.tick.pips()))
                .transpose()?
                .unwrap_or(asset.tick.pips()),
            order_count: self.execution.orders().len(),
            cash_budget: self.strategy_budget(market, leg)?,
            taker_enabled: self.identity.protocol_version != 3 || budget_taker.is_some(),
            budget_taker,
            send_window: [
                self.cycle_window(market, leg, pm_types::OrderType::Gtd),
                self.cycle_window(market, leg, pm_types::OrderType::Fok),
            ],
        }))
    }
    fn apply(&mut self, market: u64, leg: Leg, op: &Op) -> Result<()> {
        if let Op::Place { spec } = op {
            require(
                spec.market == market && spec.leg == leg,
                "automation placement scope",
            )?;
            return self.strategy_place(spec);
        }
        let id = match op {
            Op::Cancel { id, .. } | Op::Consume { id } | Op::Keep { id } => *id,
            Op::Place { .. } => return Err(Error::Invalid("automation operation")),
        };
        let state = self.automation_state()?;
        let plan = state
            .orders
            .get(&id)
            .ok_or(Error::Invalid("automation order metadata"))?;
        let order = self
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("automation order"))?;
        require(
            plan.spec.market == market && plan.spec.leg == leg && order.core().active(),
            "automation operation scope",
        )?;
        match op {
            Op::Cancel { ready_ms, .. } => {
                require(
                    (plan.spec.kind == Kind::Maker
                        || (plan.spec.kind == Kind::ShareHedge && self.btc5_trial().is_some())
                        || (plan.spec.kind == Kind::ShareTake && state.config.wvm_btc5()))
                        && state.now.checked_add(s::LATENCY_MS) == Some(*ready_ms),
                    "automation cancel timing",
                )?;
                self.cancel_automation_order(id)
            }
            Op::Keep { .. } => require(
                plan.spec.kind == Kind::Maker && !plan.cancel_requested,
                "automation keep identity",
            ),
            Op::Consume { .. } => {
                require(
                    plan.spec.kind == Kind::WaitingTake && order.unsigned,
                    "automation consume identity",
                )?;
                self.cancel_automation_order(id)
            }
            Op::Place { .. } => Err(Error::Invalid("automation operation")),
        }
    }
}
