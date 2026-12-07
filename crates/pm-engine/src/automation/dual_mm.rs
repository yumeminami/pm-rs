//! The bounded Dual MM candidate uses the authenticated owner's journal and risk.
use super::runtime::cash;
use crate::{
    model::Account,
    strategy_runtime::{
        config::{Leg, Market},
        lifecycle::DualMmBtc5,
        Decisions, Kind, Op, Runtime, Spec, Step, Valuation,
    },
    Error, Result,
};
use pm_oms::strategy::{
    self as s, HedgeAsk, HedgeAssessment, HedgeDepth, HedgeParams, HedgeQuote, OpeningLimits,
    OpeningMarket, OpeningReservation,
};
use pm_types::OrderType;

fn picos(micros: i64) -> Result<i64> {
    micros
        .checked_mul(1_000_000)
        .ok_or(Error::Invalid("BTC5 cash conversion"))
}

enum HedgeState {
    Ready(Leg, HedgeQuote),
    Held(&'static str),
}

impl Account {
    pub(super) fn btc5_trial(&self) -> Option<&DualMmBtc5> {
        self.automation
            .as_ref()?
            .cycle
            .as_ref()?
            .policy
            .dual_mm_btc5
            .as_ref()
    }

    pub(crate) fn btc5_pair_inputs(&self, id: u64) -> Result<Option<[crate::model::Input; 2]>> {
        let state = self.automation_state()?;
        let Some(plan) = state.orders.get(&id).filter(|p| p.spec.kind == Kind::Maker) else {
            return Ok(None);
        };
        if self.btc5_trial().is_none() {
            return Ok(None);
        }
        let working = self.working_in(plan.spec.market, None)?;
        let [(first, a, Kind::Maker), (second, b, Kind::Maker)] = working.as_slice() else {
            return Ok(None);
        };
        if a == b || ![*first, *second].contains(&id) {
            return Ok(None);
        }
        let input = |id: u64| -> Result<_> {
            let row = self
                .execution
                .orders()
                .get(&id)
                .ok_or(Error::Invalid("BTC5 batch ownership"))?;
            Ok(self
                .automation_sendable(&row.input, state.now)
                .is_ok()
                .then(|| row.input.clone()))
        };
        Ok(input(*first)?
            .zip(input(*second)?)
            .map(|(first, second)| [first, second]))
    }

    pub(crate) fn is_btc5_pair_leg(&self, id: u64) -> bool {
        self.btc5_trial().is_some()
            && self
                .automation
                .as_ref()
                .and_then(|s| s.orders.get(&id))
                .is_some_and(|p| p.spec.kind == Kind::Maker)
    }

    fn working_in(&self, market: u64, except: Option<u64>) -> Result<Vec<(u64, Leg, Kind)>> {
        let state = self.automation_state()?;
        let mut working = Vec::new();
        for (id, row) in &state.orders {
            if row.spec.market == market && Some(*id) != except {
                let order = self
                    .execution
                    .orders()
                    .get(id)
                    .ok_or(Error::Invalid("BTC5 owned order"))?;
                if order.core().active() || cash(order)? > 0 {
                    working.push((*id, row.spec.leg, row.spec.kind));
                }
            }
        }
        Ok(working)
    }

    fn confirmed_btc5(&self, market: &Market) -> Result<OpeningMarket> {
        let up = market.token(Leg::Up)?;
        let down = market.token(Leg::Down)?;
        let book = self.execution.book();
        Ok(OpeningMarket {
            window_start: market.start_s,
            up_micros: book.ledger(up)?.settled_shares().micros(),
            down_micros: book.ledger(down)?.settled_shares().micros(),
            spent_picos: picos(self.automation_open_cost(&[up, down])?)?,
        })
    }

    fn btc5_hedge(
        &self,
        market: &Market,
        now: u64,
        except: Option<u64>,
    ) -> Result<Option<(Leg, HedgeQuote)>> {
        Ok(match self.assess_btc5_hedge(market, now, except)? {
            HedgeState::Ready(leg, quote) => Some((leg, quote)),
            HedgeState::Held(_) => None,
        })
    }

    fn assess_btc5_hedge(
        &self,
        market: &Market,
        now: u64,
        except: Option<u64>,
    ) -> Result<HedgeState> {
        let state = self.automation_state()?;
        let trial = self
            .btc5_trial()
            .ok_or(Error::Invalid("BTC5 trial policy"))?;
        let held = if state.paused {
            Some("paused")
        } else if self.alarm || self.financial_pending() {
            Some("awaiting_reconciliation")
        } else if let Some(reason) = state.market_data_hold(market.id) {
            Some(reason)
        } else if !market.quoting(now) {
            Some("outside_quote_window")
        } else if !self.working_in(market.id, except)?.is_empty() {
            Some("working_orders")
        } else {
            None
        };
        if let Some(reason) = held {
            return Ok(HedgeState::Held(reason));
        }
        let position = self.confirmed_btc5(market)?;
        if position.up_micros == position.down_micros
            || profit_floor(position)? >= picos(trial.take_profit_micros)?
        {
            return Ok(HedgeState::Held("position_locked"));
        }
        let leg = if position.up_micros < position.down_micros {
            Leg::Up
        } else {
            Leg::Down
        };
        let book = state.book(market.id, leg)?;
        let Some(event_at_ms) = book.at else {
            return Ok(HedgeState::Held("missing_depth"));
        };
        let asks = book
            .asks
            .iter()
            .map(|&(price_pips, shares_micros)| HedgeAsk {
                price_pips,
                shares_micros,
            })
            .collect::<Vec<_>>();
        let assessment = s::assess_btc5_share_hedge(
            position,
            HedgeDepth {
                outcome: leg.outcome(),
                received_at_ms: book.received_ms.unwrap_or(event_at_ms),
                event_at_ms,
                asks: &asks,
            },
            now,
            false,
            HedgeParams {
                tick_pips: market.tick_pips,
                minimum_micros: market.min_qty_micros,
                fee_rate_ppm: trial.fee_rate_ppm,
                window_loss_cap_micros: trial.window_loss_micros,
                defensive_loss_cap_micros: trial.defensive_loss_micros,
            },
        )
        .map_err(|_| Error::Invalid("BTC5 hedge pricing"))?;
        Ok(match assessment {
            HedgeAssessment::Quote(quote) => {
                if let Some(multiple) = trial
                    .hedge_stability_depth_multiple
                    .filter(|_| !quote.defensive)
                {
                    let depth = quote
                        .shares_micros
                        .checked_mul(i64::from(multiple))
                        .ok_or(Error::Invalid("BTC5 hedge stability depth"))?;
                    if !book.hedge_asks.as_ref().is_some_and(|history| {
                        history.funded_for_hedge(now, quote.limit_pips, depth)
                    }) {
                        return Ok(HedgeState::Held("hedge_depth_unstable"));
                    }
                }
                HedgeState::Ready(leg, quote)
            }
            HedgeAssessment::Blocked(reason) => HedgeState::Held(reason.label()),
        })
    }

    pub(crate) fn btc5_hedge_observation(&self, window: u64) -> Result<Option<&'static str>> {
        let state = self.automation_state()?;
        let Some(market) = state.config.markets.iter().find(|m| m.start_s == window) else {
            return Ok(None);
        };
        let position = self.confirmed_btc5(market)?;
        if position.up_micros == position.down_micros {
            return Ok(None);
        }
        Ok(Some(
            match self.assess_btc5_hedge(market, state.now, None)? {
                HedgeState::Held(reason) => reason,
                HedgeState::Ready(leg, quote) => {
                    if !self.cycle_window(market.id, leg, OrderType::Gtc) {
                        "cycle_not_ready"
                    } else if quote.cost_cap_micros > self.strategy_budget(market.id, leg)? {
                        "insufficient_budget"
                    } else {
                        "policy_eligible"
                    }
                }
            },
        ))
    }

    pub(super) fn hedge_matches(&self, spec: &Spec, now: u64, except: Option<u64>) -> Result<bool> {
        let market = self.automation_state()?.market(spec.market)?;
        Ok(self
            .btc5_hedge(market, now, except)?
            .is_some_and(|(leg, q)| {
                leg == spec.leg
                    && q.limit_pips == spec.price_pips
                    && q.shares_micros == spec.qty_micros
            }))
    }

    fn opening_size(
        &self,
        market: &Market,
        prices: s::OpeningPrices,
    ) -> Result<Option<s::OpeningSize>> {
        let state = self.automation_state()?;
        let trial = self
            .btc5_trial()
            .ok_or(Error::Invalid("BTC5 trial policy"))?;
        let params = state.params_for_market(market.id)?;
        let available_cash = self
            .strategy_budget(market.id, Leg::Up)?
            .min(self.strategy_budget(market.id, Leg::Down)?);
        let pair_pips = i64::from(prices.up_pips.saturating_add(prices.down_pips));
        let desired_micros = available_cash
            .checked_div(pair_pips)
            .and_then(|lots| lots.checked_mul(10_000))
            .ok_or(Error::Invalid("BTC5 paired funds grid"))?
            .min(params.base_qty_micros);
        if desired_micros < market.min_qty_micros {
            return Ok(None);
        }
        let markets = state
            .config
            .markets
            .iter()
            .map(|m| self.confirmed_btc5(m))
            .collect::<Result<Vec<_>>>()?;
        let open_spend = markets
            .iter()
            .try_fold(0_i64, |sum, p| sum.checked_add(p.spent_picos / 1_000_000))
            .ok_or(Error::Invalid("BTC5 open cost sum"))?;
        let realized = self
            .execution
            .book()
            .settled_cash()
            .micros()
            .checked_sub(self.opening.cash)
            .and_then(|n| n.checked_add(open_spend))
            .ok_or(Error::Invalid("BTC5 realized cash"))?;
        let mut reservations = Vec::new();
        for (id, order) in self.execution.orders() {
            let hold = cash(order)?;
            if hold == 0 {
                continue;
            }
            let row = state
                .orders
                .get(id)
                .ok_or(Error::Invalid("BTC5 reservation identity"))?;
            let index = state
                .config
                .markets
                .iter()
                .position(|m| m.id == row.spec.market)
                .ok_or(Error::Invalid("BTC5 reservation market"))?;
            reservations.push(OpeningReservation {
                market: index,
                outcome: row.spec.leg.outcome(),
                quantity_micros: row.spec.qty_micros.saturating_sub(order.executed().gross),
                cost_picos: picos(hold)?,
            });
        }
        let index = state
            .config
            .markets
            .iter()
            .position(|m| m.id == market.id)
            .ok_or(Error::Invalid("BTC5 opening market"))?;
        let size = s::size_btc5_opening(
            prices,
            &markets,
            &reservations,
            index,
            realized,
            OpeningLimits {
                portfolio: params.limits(),
                cumulative_loss_micros: trial.cumulative_loss_micros,
                window_loss_micros: trial.window_loss_micros,
                desired_micros,
                minimum_micros: market.min_qty_micros,
            },
        )
        .map_err(|_| Error::Invalid("BTC5 opening risk"))?;
        Ok(size.filter(|s| {
            s.up_reserved_micros
                .checked_add(s.down_reserved_micros)
                .is_some_and(|cost| cost <= available_cash)
        }))
    }

    pub(super) fn decide_dual_mm_btc5(&mut self) -> Result<Decisions> {
        let valuations = self.valuations()?;
        let mut steps = Vec::new();
        for value in &valuations {
            self.decide_btc5_market(value, &mut steps)?;
        }
        Ok(Decisions { valuations, steps })
    }

    fn decide_btc5_market(&mut self, value: &Valuation, steps: &mut Vec<Step>) -> Result<()> {
        let state = self.automation_state()?;
        let market = state.market(value.market)?.clone();
        let now = state.now;
        let Some(trial) = self.btc5_trial() else {
            return Ok(());
        };
        if state.paused || !market.quoting(now) {
            return Ok(());
        }
        let position = self.confirmed_btc5(&market)?;
        let flat =
            position.up_micros == 0 && position.down_micros == 0 && position.spent_picos == 0;
        let prices = if flat && state.fresh(market.id) {
            value
                .fair_value_ppt
                .map(|fair| {
                    s::btc5_opening_prices(
                        state.book(market.id, Leg::Up)?.policy(),
                        state.book(market.id, Leg::Down)?.policy(),
                        market.tick_pips,
                        now,
                        fair,
                    )
                    .map_err(|_| Error::Invalid("BTC5 opening prices"))
                })
                .transpose()?
                .flatten()
        } else {
            None
        };
        let working = self.working_in(market.id, None)?;
        if !working.is_empty() {
            let both_unsigned = working
                .iter()
                .all(|(id, ..)| self.execution.orders().get(id).is_some_and(|o| o.unsigned));
            let both_on_book = working.iter().all(|(id, ..)| {
                self.execution.orders().get(id).is_some_and(|o| {
                    !o.unsigned
                        && o.matched() == 0
                        && matches!(
                            o.state(),
                            pm_oms::OrderState::Ack | pm_oms::OrderState::Live
                        )
                })
            });
            let keep_pair = flat
                && working.len() == 2
                && (both_unsigned || both_on_book)
                && working.iter().all(|(id, leg, kind)| {
                    prices.zip(state.orders.get(id)).is_some_and(|(p, row)| {
                        *kind == Kind::Maker
                            && !row.cancel_requested
                            && row.spec.price_pips
                                == if *leg == Leg::Up {
                                    p.up_pips
                                } else {
                                    p.down_pips
                                }
                    })
                });
            if !keep_pair {
                for (id, leg, kind) in working {
                    let order = self
                        .execution
                        .orders()
                        .get(&id)
                        .ok_or(Error::Invalid("BTC5 cancel ownership"))?;
                    let row = self
                        .automation_state()?
                        .orders
                        .get(&id)
                        .ok_or(Error::Invalid("BTC5 cancel plan"))?;
                    if !order.core().active() || row.cancel_requested {
                        continue;
                    }
                    // A fresh unsigned hedge still has to reach the sender. A sent
                    // GTC must drain before any replacement, even before fills arrive.
                    if kind == Kind::ShareHedge
                        && order.unsigned
                        && self.hedge_matches(&row.spec, now, Some(id))?
                    {
                        continue;
                    }
                    let op = Op::Cancel {
                        id,
                        ready_ms: now.saturating_add(s::LATENCY_MS),
                    };
                    self.btc5_step(
                        steps,
                        market.id,
                        leg,
                        kind == Kind::ShareHedge,
                        "btc5_cancel_and_reconcile",
                        op,
                    )?;
                }
            }
            return Ok(());
        }
        if self.alarm
            || self.financial_pending()
            || profit_floor(position)? >= picos(trial.take_profit_micros)?
        {
            return Ok(());
        }
        let expires_ms = market
            .quote_end_s
            .checked_mul(1000)
            .ok_or(Error::Invalid("BTC5 quote expiry"))?;
        if !flat {
            if let Some((leg, q)) = self.btc5_hedge(&market, now, None)? {
                if self.cycle_window(market.id, leg, OrderType::Gtc)
                    && q.cost_cap_micros <= self.strategy_budget(market.id, leg)?
                {
                    let spec = Spec {
                        id: self.automation_state()?.next_id,
                        market: market.id,
                        leg,
                        kind: Kind::ShareHedge,
                        price_pips: q.limit_pips,
                        qty_micros: q.shares_micros,
                        ready_ms: now,
                        expires_ms,
                    };
                    self.btc5_step(
                        steps,
                        market.id,
                        leg,
                        true,
                        if q.defensive {
                            "btc5_defensive_hedge"
                        } else {
                            "btc5_profitable_hedge"
                        },
                        Op::Place { spec },
                    )?;
                }
            }
            return Ok(());
        }
        if let Some(prices) = prices {
            let ready_ms = now;
            if ready_ms >= expires_ms
                || self.execution.orders().len() > 510
                || ![Leg::Up, Leg::Down]
                    .iter()
                    .all(|leg| self.cycle_window(market.id, *leg, OrderType::Gtc))
            {
                return Ok(());
            }
            if let Some(size) = self.opening_size(&market, prices)? {
                for (leg, price_pips) in [(Leg::Up, prices.up_pips), (Leg::Down, prices.down_pips)]
                {
                    let spec = Spec {
                        id: self.automation_state()?.next_id,
                        market: market.id,
                        leg,
                        kind: Kind::Maker,
                        price_pips,
                        qty_micros: size.quantity_micros,
                        ready_ms,
                        expires_ms,
                    };
                    self.btc5_step(
                        steps,
                        market.id,
                        leg,
                        false,
                        "btc5_paired_opening",
                        Op::Place { spec },
                    )?;
                }
            }
        }
        Ok(())
    }

    fn btc5_step(
        &mut self,
        steps: &mut Vec<Step>,
        market: u64,
        leg: Leg,
        taker: bool,
        reason: &str,
        op: Op,
    ) -> Result<()> {
        self.apply(market, leg, &op)?;
        steps.push(Step {
            market,
            leg,
            taker,
            reason: reason.into(),
            operations: vec![op],
        });
        Ok(())
    }
}

fn profit_floor(position: OpeningMarket) -> Result<i64> {
    picos(position.up_micros.min(position.down_micros))?
        .checked_sub(position.spent_picos)
        .ok_or(Error::Invalid("BTC5 settlement floor"))
}
