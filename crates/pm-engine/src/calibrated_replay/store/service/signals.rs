//! Strategy-specific quote gates and admission, over one account view.
use super::sources::Workers;
use super::{Settings, Snapshot};
use crate::calibrated_replay::{
    ceil,
    store::{Profile, Series, State, Window},
};
use crate::{require, Error, Result};
use pm_oms::strategy::{
    self as strategy, AskProfile, Book, Context, Limits, Outcome, PaperAction, PaperLeg,
    PaperMmLane, PaperMmProfile, PaperMmStrategy, PaperRole, PaperSignal, Portfolio, Position,
    Reservation,
};
use pm_types::Side;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Risk {
    initial_cash_micros: i64,
    window_cost_micros: i64,
    total_cost_micros: i64,
    window_net_micros: i64,
    total_net_micros: Option<i64>,
    loss_limit_micros: Option<i64>,
    max_fills: Option<u64>,
}

impl Risk {
    pub(super) fn apply_wvm_strategy(&mut self, strategy: &crate::wvm_strategy::Strategy) {
        self.window_cost_micros = strategy.market_cost_micros;
        self.window_net_micros = strategy.market_net_micros;
        self.total_net_micros = Some(strategy.total_net_micros);
    }

    pub(super) fn check(&self) -> Result<()> {
        require(
            self.initial_cash_micros > 0
                && self.window_cost_micros > 0
                && self.total_cost_micros > 0
                && self.window_net_micros > 0
                && self.total_net_micros.is_none_or(|v| v > 0)
                && self.loss_limit_micros.is_none_or(|v| v > 0)
                && self.max_fills != Some(0),
            "paper risk settings",
        )
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Rules {
    Bosona,
    Hydrogen,
    Ask {
        clip_micros: i64,
        pair_target_pips: u32,
        min_action_spacing_ms: u64,
        hedge_ratio_ppm: u32,
        direction_ppm: u32,
        take_profit_pips: u32,
        stop_loss_pips: u32,
        flatten_before_ms: u64,
    },
    Mm {
        base_qty_micros: i64,
        delta_ppt: i64,
        shrink_ppt: i64,
        fair_refresh_ms: u64,
        min_maker_edge_ppt: i64,
        min_taker_edge_ppt: i64,
    },
}

impl Rules {
    pub(super) fn with_wvm_strategy(
        self,
        strategy: &crate::wvm_strategy::Strategy,
    ) -> Result<Self> {
        let Self::Mm {
            fair_refresh_ms, ..
        } = self
        else {
            return Err(Error::Invalid("WVM strategy requires MM paper rules"));
        };
        Ok(Self::Mm {
            base_qty_micros: strategy.base_qty_micros,
            delta_ppt: strategy.delta_ppt,
            shrink_ppt: strategy.shrink_ppt,
            fair_refresh_ms,
            min_maker_edge_ppt: strategy.maker_edge_ppt,
            min_taker_edge_ppt: strategy.taker_edge_ppt,
        })
    }

    pub(super) fn check(&self, profile: Profile) -> Result<()> {
        require(
            matches!(
                (profile, self),
                (Profile::BosonaG2, Self::Bosona)
                    | (Profile::DspHydrogen, Self::Hydrogen)
                    | (Profile::AskForApproval, Self::Ask { .. })
                    | (Profile::DualMm | Profile::Wvm, Self::Mm { .. })
            ),
            "paper configuration profile mismatch",
        )
    }

    pub(super) fn with_overrides(
        self,
        profile: Profile,
        rules: &serde_json::Value,
    ) -> Result<Self> {
        let (
            Self::Mm {
                base_qty_micros,
                delta_ppt,
                shrink_ppt,
                fair_refresh_ms,
                min_maker_edge_ppt,
                min_taker_edge_ppt,
            },
            prefix,
        ) = (
            self,
            if matches!(profile, Profile::Wvm) {
                "wvm"
            } else {
                "mm"
            },
        )
        else {
            return Ok(self);
        };
        let percentage = |key, fallback| -> Result<i64> {
            let Some(value) = rules.get(format!("{prefix}_{key}")) else {
                return Ok(fallback);
            };
            let raw = value
                .as_f64()
                .filter(|v| (0.0..=1.0).contains(v))
                .ok_or(Error::Invalid("paper fair value override"))?;
            // Format twelve fractional places before conversion, with no silent
            // overflow or locale-dependent decimal handling.
            format!("{raw:.12}")
                .replace('.', "")
                .parse()
                .map_err(|_| Error::Invalid("paper fair value override precision"))
        };
        let lot = match rules.get(format!("{prefix}_base_shares")) {
            Some(value) => value
                .as_i64()
                .filter(|v| *v > 0)
                .and_then(|v| v.checked_mul(1_000_000))
                .ok_or(Error::Invalid("paper lot override"))?,
            None => base_qty_micros,
        };
        Ok(Self::Mm {
            base_qty_micros: lot,
            delta_ppt: percentage("delta", delta_ppt)?,
            shrink_ppt: percentage("shrink", shrink_ppt)?,
            fair_refresh_ms,
            min_maker_edge_ppt,
            min_taker_edge_ppt: if matches!(profile, Profile::Wvm) {
                percentage("take_min_edge", min_taker_edge_ppt)?
            } else {
                min_taker_edge_ppt
            },
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct FairValue {
    pub(super) probability_ppt: i64,
    pub(super) reference_prices: Option<(i64, i64)>,
}

#[derive(Clone, Copy)]
struct CachedModel {
    value: FairValue,
    candle_ms: u64,
    at_ms: u64,
}

#[derive(Default)]
pub(super) struct MmDecision {
    pub(super) fair: Option<FairValue>,
    pub(super) model_ppt: Option<i64>,
    pub(super) hold: Option<&'static str>,
    pub(super) maker_up: Option<&'static str>,
    pub(super) maker_down: Option<&'static str>,
    pub(super) taker_up: Option<&'static str>,
    pub(super) taker_down: Option<&'static str>,
}

impl MmDecision {
    pub(super) fn held(reason: &'static str) -> Self {
        Self {
            hold: Some(reason),
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(super) struct Cache {
    models: BTreeMap<String, CachedModel>,
    btc_quotes: Vec<Reservation>,
    eth_quotes: Vec<Reservation>,
    pub(super) decision: MmDecision,
}

impl Cache {
    fn quotes(&mut self, series: Series) -> &mut Vec<Reservation> {
        match series {
            Series::Btc5 => &mut self.btc_quotes,
            Series::Eth5 => &mut self.eth_quotes,
        }
    }

    pub(super) fn clear_quotes(&mut self, series: Series) {
        self.quotes(series).clear();
    }
}

fn candidate_id(window: &Window) -> u64 {
    window
        .market
        .start_s
        .saturating_mul(2)
        .saturating_add(u64::from(window.market.series == Series::Eth5))
}

fn guard_unit_cost(price: u32, role: PaperRole, fee: u32) -> Result<i64> {
    strategy::paper_mm_unit_cost(price, role, fee)
        .map_err(|_| Error::Invalid("Paper settlement guard order cost"))
}

const WVM_BTC5_REDUCE_ONLY_FROM_MS: u64 = 180_000;

fn remaining_gap(window: &Window, market: u64, outcome: Outcome, reserves: &[Reservation]) -> i64 {
    let (own, opposite) = match outcome {
        Outcome::Up => (window.up, window.down),
        Outcome::Down => (window.down, window.up),
    };
    // A resting buy can fill before the new buy. Use confirmed shares on the
    // opposite side and reserve every still-open buy on the candidate side.
    reserves
        .iter()
        .filter(|r| r.market == market && r.outcome == outcome)
        .fold(
            opposite.shares_micros.saturating_sub(own.shares_micros),
            |gap, r| gap.saturating_sub(r.remaining_micros),
        )
        .max(0)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Bundled stream snapshot with an explicit portfolio"
)]
pub(super) fn mm_actions(
    state: &State,
    snap: &Snapshot,
    window: &Window,
    at: u64,
    fee: u32,
    settings: &Settings,
    cache: &mut Cache,
    candle_ms: Option<u64>,
    read_model: impl FnOnce() -> std::result::Result<FairValue, &'static str>,
) -> Result<Vec<PaperAction>> {
    let Rules::Mm {
        base_qty_micros,
        delta_ppt,
        shrink_ppt,
        fair_refresh_ms,
        min_maker_edge_ppt,
        min_taker_edge_ppt,
    } = settings.rules
    else {
        return Err(Error::Invalid("paper MM rules"));
    };
    let series = snap.market.series;
    cache.clear_quotes(series);
    cache.decision = MmDecision::default();
    let window_start = window.market.start_ms()?;
    let elapsed = at.saturating_sub(window_start);
    let start = settings
        .wvm_btc5_start_ms
        .filter(|_| series == Series::Btc5);
    let policy = if matches!(state.profile, Profile::Wvm) {
        if at < window_start
            || !(start.unwrap_or(strategy::WVM_START_MS)..=270_000).contains(&elapsed)
            || (settings.frozen_btc5_strategy && elapsed == 270_000)
        {
            cache.decision.hold = Some("outside_quote_window");
            return Ok(Vec::new());
        }
        PaperMmStrategy::Wvm
    } else {
        PaperMmStrategy::DualMm
    };
    if !snap.supports_twap60 || snap.market.start_s < 1_786_665_600 {
        cache.decision.hold = Some("unsupported_resolution");
        return Ok(Vec::new());
    }
    let Some(up) = snap.up.as_ref() else {
        cache.decision.hold = Some("up_book_missing");
        return Ok(Vec::new());
    };
    let Some((bid, ask)) = up.bid_pips.zip(up.ask_pips) else {
        cache.decision.hold = Some("up_book_incomplete");
        return Ok(Vec::new());
    };
    if !up.fresh(at) {
        cache.decision.hold = Some(if bid >= ask {
            "up_book_locked_or_crossed"
        } else {
            "up_book_stale"
        });
        return Ok(Vec::new());
    }
    cache.models.retain(|key, value| {
        key == &snap.market.condition_id || at.saturating_sub(value.at_ms) < 600_000
    });
    let key = &snap.market.condition_id;
    // Cache the reference calculation only. Mix the current book into each decision.
    let (model, model_at) = match cache.models.get(key).copied() {
        Some(model)
            if candle_ms == Some(model.candle_ms)
                && at.saturating_sub(model.at_ms) < fair_refresh_ms =>
        {
            (model.value, model.at_ms)
        }
        _ => match read_model() {
            Ok(value) => {
                if let Some(candle_ms) = candle_ms {
                    cache.models.insert(
                        key.clone(),
                        CachedModel {
                            value,
                            candle_ms,
                            at_ms: at,
                        },
                    );
                }
                (value, at)
            }
            Err(reason) => {
                cache.models.remove(key);
                cache.decision.hold = Some(reason);
                return Ok(Vec::new());
            }
        },
    };
    let Ok(probability_ppt) = strategy::shrink(model.probability_ppt, bid, ask, shrink_ppt) else {
        cache.decision.hold = Some("fair_value_invalid");
        return Ok(Vec::new());
    };
    let fair = FairValue {
        probability_ppt,
        reference_prices: model.reference_prices,
    };
    cache.decision.model_ppt = Some(model.probability_ppt);
    cache.decision.fair = Some(fair);
    let profile = PaperMmProfile {
        strategy: policy,
        wvm_start_ms: start,
        delta_ppt,
        min_maker_edge_ppt,
        min_taker_edge_ppt,
        base_qty_micros,
        initial_cash_micros: settings.risk.initial_cash_micros,
        limits: Limits {
            market_net_micros: settings.risk.window_net_micros,
            market_cost_micros: settings.risk.window_cost_micros,
            total_net_micros: settings
                .risk
                .total_net_micros
                .ok_or(Error::Invalid("paper MM net exposure limit"))?,
            total_cost_micros: settings.risk.total_cost_micros,
        },
    };
    let market = candidate_id(window);
    let reduce_only = settings.wvm_btc5_late_reduce_only
        && policy == PaperMmStrategy::Wvm
        && series == Series::Btc5
        && elapsed >= WVM_BTC5_REDUCE_ONLY_FROM_MS;
    let mut occupied = Vec::new();
    let mut reserve_id = state.last_order_id;
    let mut reserves = Vec::new();
    if settings.settlement_guard.is_some() {
        for (id, order) in state
            .account
            .orders()
            .iter()
            .filter(|(_, order)| !order.terminal())
        {
            let intent = order.core().risk().intent();
            let (condition, side) = state
                .instruments
                .get(&intent.instrument())
                .ok_or(Error::Invalid("Paper settlement guard instrument"))?;
            let row = state
                .windows
                .get(condition)
                .ok_or(Error::Invalid("Paper settlement guard market"))?;
            let role = if order.simulator.uses_depth() {
                PaperRole::Taker
            } else {
                PaperRole::Maker
            };
            let outcome = match side {
                super::super::Outcome::Up => Outcome::Up,
                super::super::Outcome::Down => Outcome::Down,
            };
            let id_market = candidate_id(row);
            let remaining = intent
                .signed_shares()
                .micros()
                .saturating_sub(order.matched());
            if remaining > 0 {
                reserves.push(Reservation {
                    id: *id,
                    market: id_market,
                    outcome,
                    remaining_micros: remaining,
                    unit_cost_ppt: guard_unit_cost(
                        intent.price().pips(),
                        role,
                        order.fee_rate_ppm,
                    )?,
                    cancel_ready_ms: None,
                });
                if id_market == market {
                    occupied.push((outcome, role));
                }
            }
        }
    } else {
        reserves.extend(
            cache
                .btc_quotes
                .iter()
                .chain(&cache.eth_quotes)
                .copied()
                .filter(|r| {
                    state
                        .windows
                        .values()
                        .any(|row| row.payout.is_none() && candidate_id(row) == r.market)
                }),
        );
    }
    let mut maker_quotes = Vec::new();
    let mut positions = state
        .windows
        .values()
        .filter(|row| {
            row.payout.is_none()
                && (row.up.shares_micros > 0
                    || row.down.shares_micros > 0
                    || row.up.cost_micros > 0
                    || row.down.cost_micros > 0
                    || candidate_id(row) == market
                    || reserves.iter().any(|r| r.market == candidate_id(row)))
        })
        .map(|row| Position {
            market: candidate_id(row),
            up_micros: row.up.shares_micros,
            down_micros: row.down.shares_micros,
            cost_micros: row.up.cost_micros.saturating_add(row.down.cost_micros),
        })
        .collect::<Vec<_>>();
    let mut actions = Vec::new();
    let credits = state
        .rebates
        .as_ref()
        .map(|rebates| rebates.credits_total())
        .transpose()?
        .unwrap_or_default();
    for role in [PaperRole::Maker, PaperRole::Taker] {
        if role == PaperRole::Taker && policy == PaperMmStrategy::DualMm {
            break;
        }
        for outcome in [Outcome::Up, Outcome::Down] {
            let decision = match (role, outcome) {
                (PaperRole::Maker, Outcome::Up) => &mut cache.decision.maker_up,
                (PaperRole::Maker, Outcome::Down) => &mut cache.decision.maker_down,
                (PaperRole::Taker, Outcome::Up) => &mut cache.decision.taker_up,
                (PaperRole::Taker, Outcome::Down) => &mut cache.decision.taker_down,
            };
            if occupied.contains(&(outcome, role)) {
                *decision = Some("pending_order");
                continue;
            }
            let Some(quote) = snap.quote(outcome) else {
                *decision = Some("book_missing");
                continue;
            };
            if !quote.fresh(at) {
                *decision = Some(match (quote.bid_pips, quote.ask_pips) {
                    (Some(bid), Some(ask)) if bid >= ask => "locked_or_crossed_book",
                    (Some(_), Some(_)) => "book_stale",
                    (None, None) => "book_empty",
                    _ => "one_sided_book",
                });
                continue;
            }
            let lane = PaperMmLane {
                context: Context {
                    market,
                    outcome,
                    now_ms: at,
                    fair_value_ppt: Some(fair.probability_ppt),
                    fair_value_at_ms: model_at,
                },
                book: Book {
                    bid_pips: quote.bid_pips,
                    ask_pips: quote.ask_pips,
                    bid_size_micros: quote.bid_size_micros,
                    ask_size_micros: quote.ask_size_micros,
                    depth_at_ms: quote.depth_at_ms,
                },
                bbo_at_ms: quote.bbo_at_ms,
                tick_pips: snap.tick,
                minimum_micros: snap.minimum,
                fee_rate_ppm: fee,
                credits_micros: credits,
                elapsed_ms: elapsed,
                taker_taken: if outcome == Outcome::Up {
                    window.took_up
                } else {
                    window.took_down
                },
            };
            let portfolio = Portfolio {
                positions: &positions,
                reservations: &reserves,
                realized_micros: state.realized_micros,
            };
            let (action, reason) =
                strategy::paper_mm_signal_with_reason(lane, profile, portfolio, role)
                    .map_err(|_| Error::Invalid("paper MM signal"))?;
            *decision = Some(reason);
            if let Some(mut action) = action {
                if let Some(guard) = settings.settlement_guard {
                    let unit = guard_unit_cost(action.price_pips, role, fee)?;
                    let room = strategy::payout_room(
                        portfolio,
                        market,
                        outcome,
                        at,
                        unit,
                        guard.window_loss_micros,
                        guard.take_profit_micros,
                    )
                    .map_err(|_| Error::Invalid("Paper settlement guard payout"))?;
                    action.size_micros = action.size_micros.min(room);
                    if reduce_only {
                        action.size_micros = action
                            .size_micros
                            .min(remaining_gap(window, market, outcome, &reserves));
                    }
                    if role == PaperRole::Taker {
                        let visible = if super::fresh_depth(quote, at) {
                            quote.ask_size_micros.unwrap_or_default()
                        } else {
                            0
                        };
                        action.size_micros = action.size_micros.min(visible);
                    }
                    action.size_micros = action
                        .size_micros
                        .saturating_sub(action.size_micros.checked_rem(10_000).unwrap_or_default());
                    if action.size_micros < snap.minimum {
                        *decision = Some(if role == PaperRole::Maker {
                            "settlement_limit"
                        } else {
                            "settlement_or_depth_limit"
                        });
                        continue;
                    }
                    reserve_id = super::super::add(reserve_id, 1)?;
                    reserves.push(Reservation {
                        id: reserve_id,
                        market,
                        outcome,
                        remaining_micros: action.size_micros,
                        unit_cost_ppt: unit,
                        cancel_ready_ms: None,
                    });
                } else if role == PaperRole::Maker {
                    // Accepted Maker lots count against later legs until this
                    // series clears its previous quote pass.
                    let reservation = Reservation {
                        id: market
                            .saturating_mul(2)
                            .saturating_add(u64::from(outcome == Outcome::Down)),
                        market,
                        outcome,
                        remaining_micros: action.size_micros,
                        unit_cost_ppt: i64::from(action.price_pips).saturating_mul(100_000_000),
                        cancel_ready_ms: None,
                    };
                    reserves.push(reservation);
                    maker_quotes.push(reservation);
                } else if let Some(position) = positions.iter_mut().find(|row| row.market == market)
                {
                    match outcome {
                        Outcome::Up => {
                            position.up_micros =
                                position.up_micros.saturating_add(action.size_micros)
                        }
                        Outcome::Down => {
                            position.down_micros =
                                position.down_micros.saturating_add(action.size_micros)
                        }
                    }
                    position.cost_micros = position
                        .cost_micros
                        .saturating_add(order_cost(action, fee)?);
                }
                actions.push(action);
            }
        }
    }
    *cache.quotes(series) = maker_quotes;
    Ok(actions)
}

fn order_cost(action: PaperAction, fee: u32) -> Result<i64> {
    let price = i128::from(action.price_pips);
    let shares = i128::from(action.size_micros);
    let gross = ceil(
        price
            .checked_mul(shares)
            .ok_or(Error::Invalid("paper cost range"))?,
        10_000,
    )?;
    let fee = if action.role == PaperRole::Taker {
        ceil(
            shares
                .checked_mul(fee.into())
                .and_then(|n| n.checked_mul(price))
                .and_then(|n| n.checked_mul(10_000i128.saturating_sub(price)))
                .ok_or(Error::Invalid("paper fee range"))?,
            100_000_000_000_000,
        )?
    } else {
        0
    };
    gross
        .checked_add(fee)
        .ok_or(Error::Invalid("paper cost range"))
}

fn calendar_day(at: u64) -> u64 {
    at.checked_div(86_400_000).unwrap_or_default()
}

struct Admission<'a> {
    risk: &'a Risk,
    at: u64,
    fee: u32,
    grid: Option<(i64, u32)>,
}

fn admit(
    state: &State,
    row: &Window,
    criteria: Admission<'_>,
    actions: Vec<PaperAction>,
) -> Result<Vec<PaperAction>> {
    let Admission {
        risk,
        at,
        fee,
        grid,
    } = criteria;
    if row.halted && !matches!(state.profile, Profile::AskForApproval) {
        return Ok(Vec::new());
    }
    let ask = matches!(state.profile, Profile::AskForApproval);
    let mut total_cost: i128 = 0;
    let mut other_net: i128 = 0;
    let mut other_loss: i128 = 0;
    let mut day_pnl = state
        .daily_realized
        .filter(|seed| seed.day == calendar_day(at))
        .map_or(0, |seed| i128::from(seed.pnl_micros));
    for (condition, item) in &state.windows {
        if let Some(paid_at) = item.settled_at_ms {
            if calendar_day(paid_at) == calendar_day(at) {
                day_pnl = day_pnl.saturating_add(item.settlement_micros.unwrap_or_default().into());
            }
            continue;
        }
        let cost = i128::from(item.up.cost_micros).saturating_add(item.down.cost_micros.into());
        total_cost = total_cost.saturating_add(cost);
        if condition != &row.market.condition_id {
            other_net = other_net.saturating_add(i128::from(
                item.up.shares_micros.abs_diff(item.down.shares_micros),
            ));
            other_loss = other_loss.saturating_add(
                cost.saturating_sub(item.up.shares_micros.min(item.down.shares_micros).into())
                    .max(0),
            );
        }
    }
    let mut cash = if grid.is_some() {
        i128::from(state.account.free_cash()?)
    } else {
        i128::from(state.account.book().settled_cash().micros())
    };
    let mut local_cost = i128::from(row.up.cost_micros).saturating_add(row.down.cost_micros.into());
    let mut up = i128::from(row.up.shares_micros);
    let mut down = i128::from(row.down.shares_micros);
    let mut accepted = Vec::new();
    let capacity = actions.len();
    for action in actions {
        let outcome = action.outcome;
        let net = if outcome == Outcome::Up {
            up.saturating_sub(down)
        } else {
            down.saturating_sub(up)
        };
        let size = i128::from(action.size_micros);
        if grid.is_some_and(|(minimum, tick)| {
            action.size_micros < minimum
                || action.size_micros.checked_rem(10_000) != Some(0)
                || !action.price_pips.is_multiple_of(tick)
        }) {
            if ask {
                return Ok(Vec::new());
            } else {
                continue;
            }
        }
        if action.side == Side::Sell {
            if capacity == 1 && size <= net {
                accepted.push(action);
            }
            continue;
        }
        let cost = i128::from(order_cost(action, fee)?);
        let spend = if ask { cost.saturating_add(8192) } else { cost };
        let projected = local_cost.saturating_add(cost);
        let net_after = net.saturating_add(size).saturating_abs();
        let paired = if outcome == Outcome::Up {
            up.saturating_add(size).min(down)
        } else {
            down.saturating_add(size).min(up)
        };
        let worst = projected
            .saturating_sub(paired)
            .max(0)
            .saturating_add(other_loss);
        let risk_pnl = if matches!(state.profile, Profile::BosonaG2) {
            i128::from(state.realized_micros)
        } else {
            day_pnl
        };
        let admitted = spend <= cash
            && projected <= i128::from(risk.window_cost_micros)
            && total_cost.saturating_add(cost) <= i128::from(risk.total_cost_micros)
            && (if ask {
                net.saturating_add(size) <= i128::from(risk.window_net_micros)
            } else {
                net_after <= i128::from(risk.window_net_micros)
            })
            && risk.total_net_micros.is_none_or(|limit| {
                size <= i128::from(limit)
                    .saturating_sub(other_net.saturating_add(net.saturating_abs()))
                    .max(0)
                    .saturating_add(net.saturating_neg().max(0))
            })
            && risk.loss_limit_micros.is_none_or(|limit| {
                risk_pnl.saturating_sub(worst) > i128::from(limit).saturating_neg()
            })
            && risk.max_fills.is_none_or(|limit| {
                row.fills
                    .saturating_add(u64::try_from(accepted.len()).unwrap_or(u64::MAX))
                    < limit
            });
        if admitted {
            local_cost = projected;
            total_cost = total_cost.saturating_add(cost);
            cash = cash.saturating_sub(spend);
            match outcome {
                Outcome::Up => up = up.saturating_add(size),
                Outcome::Down => down = down.saturating_add(size),
            }
            accepted.push(action);
        } else if ask {
            return Ok(Vec::new());
        }
    }
    Ok(accepted)
}

pub(super) fn plan(
    state: &State,
    snap: &Snapshot,
    fee: u32,
    at: u64,
    settings: &Settings,
    workers: &mut Workers,
    cache: &mut Cache,
) -> Result<Vec<PaperAction>> {
    let row = state
        .windows
        .get(&snap.market.condition_id)
        .ok_or(Error::Invalid("paper decision window"))?;
    if matches!(settings.rules, Rules::Mm { .. }) {
        let Some(candle_ms) = workers.reference_candle_ms(snap.market.series, at) else {
            cache.models.remove(&snap.market.condition_id);
            cache.clear_quotes(snap.market.series);
            cache.decision = MmDecision::held("reference_history_not_ready");
            return Ok(Vec::new());
        };
        return mm_actions(
            state,
            snap,
            row,
            at,
            fee,
            settings,
            cache,
            Some(candle_ms),
            || workers.fair(snap.market.series, snap.market.start_s, at),
        );
    }
    let (Some(up), Some(down)) = (snap.up.as_ref(), snap.down.as_ref()) else {
        return Ok(Vec::new());
    };
    if !up.fresh(at) || !down.fresh(at) {
        return Ok(Vec::new());
    }
    let elapsed = at.saturating_sub(snap.market.start_ms()?);
    let quotes = snap.prices().ok_or(Error::Invalid("paper fresh quotes"))?;
    let [bu, au, bd, ad] = quotes;
    let facts = PaperSignal {
        up: PaperLeg {
            bid_pips: bu,
            ask_pips: au,
            shares_micros: row.up.shares_micros,
            cost_picos: row.up.cost_micros.saturating_mul(1_000_000),
        },
        down: PaperLeg {
            bid_pips: bd,
            ask_pips: ad,
            shares_micros: row.down.shares_micros,
            cost_picos: row.down.cost_micros.saturating_mul(1_000_000),
        },
        elapsed_ms: elapsed,
        tick_pips: snap.tick,
        fee_rate_ppm: fee,
    };
    let last = row.last_up_ms.max(row.last_down_ms);
    let actions = match settings.rules {
        Rules::Bosona if row.admitted => strategy::bosona_g2(facts).map(|mut proposed| {
            proposed.retain(|action| {
                match action.outcome {
                    Outcome::Up => row.last_up_ms,
                    Outcome::Down => row.last_down_ms,
                }
                .is_none_or(|ms| at.saturating_sub(ms) >= 1_000)
            });
            proposed
        }),
        Rules::Bosona => return Ok(Vec::new()),
        Rules::Hydrogen => {
            let spacing = if elapsed >= 270_000 || row.last_book_prices != Some(quotes) {
                500
            } else {
                2_500
            };
            if last.is_some_and(|ms| at.saturating_sub(ms) < spacing) {
                return Ok(Vec::new());
            }
            strategy::hydrogen_v2(facts)
        }
        Rules::Ask {
            clip_micros,
            pair_target_pips,
            min_action_spacing_ms,
            hedge_ratio_ppm,
            direction_ppm,
            take_profit_pips,
            stop_loss_pips,
            flatten_before_ms,
        } => strategy::ask_v3(
            facts,
            AskProfile {
                duration_ms: 300_000,
                action_age_ms: last.map(|ms| at.saturating_sub(ms)),
                interval_ms: min_action_spacing_ms,
                halted: row.halted,
                minimum_micros: snap.minimum,
                clip_micros,
                hedge_ratio_ppm,
                direction_ppm,
                pair_target_pips,
                take_profit_pips,
                stop_loss_pips,
                flatten_before_ms,
            },
        ),
        Rules::Mm { .. } => return Err(Error::Invalid("paper replica rules")),
    }
    .map_err(|_| Error::Invalid("paper replica signal"))?;
    admit(
        state,
        row,
        Admission {
            risk: &settings.risk,
            at,
            fee,
            grid: Some((snap.minimum, snap.tick)),
        },
        actions,
    )
}

pub(super) fn admit_delivery(
    state: &State,
    condition: &str,
    settings: &Settings,
    at: u64,
    fee: u32,
    action: PaperAction,
) -> Result<bool> {
    if matches!(state.profile, Profile::DualMm | Profile::Wvm) {
        return Ok(true);
    }
    let row = state
        .windows
        .get(condition)
        .ok_or(Error::Invalid("paper delivery window"))?;
    let admitted = admit(
        state,
        row,
        Admission {
            risk: &settings.risk,
            at,
            fee,
            grid: None,
        },
        vec![action],
    )?;
    Ok(!admitted.is_empty())
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::calibrated_replay::store::{Market, Opening};

    const START: u64 = 1_796_281_800;
    const AT: u64 = 1_796_281_840_000;

    fn snapshot(series: Series, cue: u32, ask: u32) -> Snapshot {
        let (slug, byte, up, down) = match series {
            Series::Btc5 => ("btc", "ab", "12345", "56789"),
            Series::Eth5 => ("eth", "cd", "12346", "56790"),
        };
        let book = |bid, ask| pm_feeds::ManagerBook {
            bid_pips: Some(bid),
            ask_pips: Some(ask),
            bid_size_micros: None,
            ask_size_micros: None,
            bbo_at_ms: AT,
            depth_at_ms: None,
        };
        Snapshot {
            market: Market {
                series,
                start_s: START,
                slug: format!("{slug}-updown-5m-{START}"),
                condition_id: format!("0x{}", byte.repeat(32)),
                up_token: up.into(),
                down_token: down.into(),
                external: None,
            },
            up: Some(book(cue, ask)),
            down: Some(book(
                10_000u32.saturating_sub(ask),
                10_000u32.saturating_sub(cue),
            )),
            tick: 100,
            minimum: 5_000_000,
            fee: None,
            supports_twap60: true,
        }
    }

    fn state(profile: Profile, snapshots: &[&Snapshot]) -> State {
        let mut state = State::new(Opening {
            version: 1,
            profile,
            cash_micros: 5_000_000_000,
            realized_micros: 0,
            last_order_id: 0,
            positions: Vec::new(),
            rebates: None,
            daily_realized: None,
            calibration_sequence: Some(0),
            wvm_strategy: None,
        })
        .unwrap();
        for snapshot in snapshots {
            state.market(snapshot.market.clone()).unwrap();
        }
        state
    }

    fn settings(delta_ppt: i64) -> Settings {
        serde_json::from_value(serde_json::json!({
            "feed_socket":"/tmp/unused", "maker_samples":"/tmp/unused",
            "btc_fee_rate_ppm":50000, "eth_fee_rate_ppm":10000,
            "risk":{"initial_cash_micros":5_000_000_000i64,"window_cost_micros":100000000,
                    "total_cost_micros":200000000,"window_net_micros":20000000,"total_net_micros":40000000},
            "rules":{"kind":"mm","base_qty_micros":17000000,"delta_ppt":delta_ppt,
                     "shrink_ppt":750_000_000_000i64,"fair_refresh_ms":5000,
                     "min_maker_edge_ppt":10_000_000_000i64,"min_taker_edge_ppt":20_000_000_000i64}
        })).unwrap()
    }

    #[test]
    fn wvm_trial_only_admits_twelve_btc5_windows() {
        let mut scheduled = settings(46_000_000_000);
        scheduled.wvm_btc5_trial_start = Some(START);
        scheduled.configure(Profile::Wvm).unwrap();
        assert_eq!(scheduled.series(Profile::Wvm), &[Series::Btc5]);
        assert!(!scheduled.admits_window(START.saturating_sub(300)));
        for n in 0_u64..12 {
            assert!(scheduled.admits_window(START.saturating_add(n.saturating_mul(300))));
        }
        assert!(!scheduled.admits_window(START.saturating_add(3_600)));

        let mut mismatched = settings(46_000_000_000);
        mismatched.wvm_btc5_trial_start = Some(START);
        assert!(mismatched.configure(Profile::DualMm).is_err());
        mismatched.stop_at_window = Some(START.saturating_add(3_600));
        assert!(mismatched.configure(Profile::Wvm).is_err());
    }

    #[test]
    fn decision_identifies_missing_opening_reference_and_resets_on_recovery() {
        let market = snapshot(Series::Btc5, 4900, 5100);
        let state = state(Profile::DualMm, &[&market]);
        let window = &state.windows[&market.market.condition_id];
        let settings = settings(20_000_000_000);
        let mut cache = Cache::default();
        let held = mm_actions(
            &state,
            &market,
            window,
            AT,
            50_000,
            &settings,
            &mut cache,
            None,
            || Err("opening_reference_missing"),
        )
        .unwrap();
        assert!(held.is_empty());
        assert_eq!(cache.decision.hold, Some("opening_reference_missing"));
        assert!(cache.decision.fair.is_none());

        let quoted = mm_actions(
            &state,
            &market,
            window,
            AT,
            50_000,
            &settings,
            &mut cache,
            None,
            || {
                Ok(FairValue {
                    probability_ppt: 500_000_000_000,
                    reference_prices: Some((100_000_000, 101_000_000)),
                })
            },
        )
        .unwrap();
        assert_eq!(quoted.len(), 2);
        assert_eq!(cache.decision.hold, None);
        assert_eq!(cache.decision.maker_up, Some("quote"));
        assert_eq!(cache.decision.maker_down, Some("quote"));
        assert_eq!(
            cache.decision.fair.and_then(|fair| fair.reference_prices),
            Some((100_000_000, 101_000_000))
        );
    }

    #[test]
    fn current_book_updates_fair_value_without_waiting_for_another_candle() {
        let before = snapshot(Series::Btc5, 3300, 3400);
        let after = snapshot(Series::Btc5, 4400, 4500);
        let state = state(Profile::DualMm, &[&before]);
        let window = &state.windows[&before.market.condition_id];
        let settings = settings(20_000_000_000);
        let mut cache = Cache::default();
        let candle = AT.saturating_sub(1);
        let raw_model = |probability_ppt| {
            Ok(FairValue {
                probability_ppt,
                reference_prices: None,
            })
        };
        mm_actions(
            &state,
            &before,
            window,
            AT,
            50_000,
            &settings,
            &mut cache,
            Some(candle),
            || raw_model(500_000_000_000),
        )
        .unwrap();
        assert_eq!(
            cache.decision.fair.unwrap().probability_ppt,
            376_250_000_000
        );

        mm_actions(
            &state,
            &after,
            window,
            AT.saturating_add(250),
            50_000,
            &settings,
            &mut cache,
            Some(candle),
            || Err("same candle should use the cached model"),
        )
        .unwrap();
        assert_eq!(
            cache.decision.fair.unwrap().probability_ppt,
            458_750_000_000
        );

        mm_actions(
            &state,
            &after,
            window,
            AT.saturating_add(1_000),
            50_000,
            &settings,
            &mut cache,
            Some(candle.saturating_add(1_000)),
            || raw_model(600_000_000_000),
        )
        .unwrap();
        assert_eq!(
            cache.decision.fair.unwrap().probability_ppt,
            483_750_000_000
        );
        assert_eq!(cache.decision.model_ppt, Some(600_000_000_000));

        let stale = mm_actions(
            &state,
            &after,
            window,
            AT.saturating_add(2_001),
            50_000,
            &settings,
            &mut cache,
            Some(candle.saturating_add(2_000)),
            || raw_model(600_000_000_000),
        )
        .unwrap();
        assert!(stale.is_empty());
        assert_eq!(cache.decision.hold, Some("up_book_stale"));
    }

    #[test]
    fn maker_quotes_reserve_capacity_before_the_other_market() {
        let btc = snapshot(Series::Btc5, 4900, 5100);
        let eth = snapshot(Series::Eth5, 4900, 5100);
        let state = state(Profile::DualMm, &[&btc, &eth]);
        let settings = settings(24_000_000_000);
        let mut cache = Cache::default();
        let mut run = |snap: &Snapshot| {
            let window = &state.windows[&snap.market.condition_id];
            mm_actions(
                &state,
                snap,
                window,
                AT,
                50_000,
                &settings,
                &mut cache,
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 500_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        let btc_orders = run(&btc);
        let eth_orders = run(&eth);
        assert_eq!(
            btc_orders
                .iter()
                .map(|order| order.size_micros)
                .collect::<Vec<_>>(),
            [17_000_000, 17_000_000]
        );
        assert_eq!(eth_orders.len(), 1);
        assert_eq!(eth_orders[0].size_micros, 6_000_000);
        assert_eq!(eth_orders[0].outcome, Outcome::Up);
    }

    #[test]
    fn wvm_taker_admission_includes_its_same_side_maker() {
        let btc = snapshot(Series::Btc5, 4000, 4100);
        let state = state(Profile::Wvm, &[&btc]);
        let window = &state.windows[&btc.market.condition_id];
        let plan = mm_actions(
            &state,
            &btc,
            window,
            AT,
            50_000,
            &settings(46_000_000_000),
            &mut Cache::default(),
            None,
            || {
                Ok(FairValue {
                    probability_ppt: 950_000_000_000,
                    reference_prices: None,
                })
            },
        )
        .unwrap();
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|action| action.role == PaperRole::Maker));
    }

    #[test]
    fn wvm_candidate_blocks_the_losing_add_and_requires_fresh_taker_depth() {
        let mut btc = snapshot(Series::Btc5, 6600, 6700);
        if let Some(ref mut up) = btc.up {
            up.ask_size_micros = Some(6_003_000);
            up.depth_at_ms = Some(AT);
        }
        let mut state = state(Profile::Wvm, &[&btc]);
        let mut settings = settings(46_000_000_000);
        settings.risk.window_net_micros = 40_000_000;
        settings.risk.total_net_micros = Some(80_000_000);
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: 17_400_000,
            take_profit_micros: 15_000_000,
        });
        let condition = &btc.market.condition_id;
        let plan = |state: &State, market: &Snapshot| {
            mm_actions(
                state,
                market,
                &state.windows[condition],
                AT,
                50_000,
                &settings,
                &mut Cache::default(),
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 950_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        let depth_plan = plan(&state, &btc);
        assert!(depth_plan
            .iter()
            .any(|a| a.role == PaperRole::Taker && a.size_micros == 6_000_000));
        if let Some(ref mut up) = btc.up {
            up.depth_at_ms = Some(AT.saturating_sub(2_001));
        }
        let stale_plan = plan(&state, &btc);
        assert!(stale_plan.iter().all(|a| a.role == PaperRole::Maker));

        let row = state.windows.get_mut(condition).unwrap();
        row.up.shares_micros = 34_000_000;
        row.down.shares_micros = 34_000_000;
        row.up.cost_micros = 15_810_000;
        row.down.cost_micros = 17_000_000;
        let guarded = plan(&state, &btc);
        assert!(guarded
            .iter()
            .all(|a| a.outcome == Outcome::Down && order_cost(*a, 50_000).unwrap() <= 1_190_000));
    }

    #[test]
    fn early_wvm_btc5_allows_guarded_maker_and_taker_from_window_start() {
        let start = START * 1000;
        let mut btc = snapshot(Series::Btc5, 4600, 4700);
        let mut eth = snapshot(Series::Eth5, 4600, 4700);
        for snap in [&mut btc, &mut eth] {
            for book in [&mut snap.up, &mut snap.down].into_iter().flatten() {
                book.bbo_at_ms = start - 1;
                book.depth_at_ms = Some(start - 1);
                book.ask_size_micros = Some(100_000_000);
            }
        }
        let state = state(Profile::Wvm, &[&btc, &eth]);
        let mut settings = settings(46_000_000_000);
        settings.wvm_btc5_start_ms = Some(0);
        assert!(settings.configure(Profile::Wvm).is_err());
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: 7_500_000,
            take_profit_micros: 15_000_000,
        });
        assert!(settings.configure(Profile::DualMm).is_err());
        settings.configure(Profile::Wvm).unwrap();
        let plan = |snap: &Snapshot, at, settings: &Settings| {
            mm_actions(
                &state,
                snap,
                &state.windows[&snap.market.condition_id],
                at,
                50_000,
                settings,
                &mut Cache::default(),
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 950_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        assert!(plan(&btc, start - 1, &settings).is_empty());
        assert!(plan(&eth, start, &settings).is_empty());
        let actions = plan(&btc, start, &settings);
        assert!(!actions.is_empty());
        assert!(actions.iter().all(|a| {
            a.role == PaperRole::Maker && order_cost(*a, 50_000).unwrap() <= 7_500_000
        }));
        if let Rules::Mm {
            ref mut min_maker_edge_ppt,
            ..
        } = settings.rules
        {
            *min_maker_edge_ppt = 900_000_000_000;
        }
        let actions = plan(&btc, start, &settings);
        assert!(!actions.is_empty());
        assert!(actions.iter().all(|a| {
            a.role == PaperRole::Taker && order_cost(*a, 50_000).unwrap() <= 7_500_000
        }));
        settings.wvm_btc5_start_ms = None;
        assert!(plan(&btc, start, &settings).is_empty());
    }

    #[test]
    fn wvm_btc5_buy_signing_preserves_the_share_limit_only_for_limits_that_can_rest() {
        let mut btc = snapshot(Series::Btc5, 4600, 4700);
        let up = btc.up.as_mut().unwrap();
        up.depth_at_ms = Some(AT);
        up.ask_size_micros = Some(100_000_000);
        let state = state(Profile::Wvm, &[&btc]);
        let mut settings = settings(5_000_000_000);
        settings.wvm_btc5_start_ms = Some(0);
        settings.taker_arrival_ms = Some(750);
        settings.rules = Rules::Mm {
            base_qty_micros: 17_000_000,
            delta_ppt: 5_000_000_000,
            shrink_ppt: 250_000_000_000,
            fair_refresh_ms: 0,
            min_maker_edge_ppt: 20_000_000_000,
            min_taker_edge_ppt: 15_000_000_000,
        };
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: i64::MAX,
            take_profit_micros: i64::MAX,
        });
        settings.configure(Profile::Wvm).unwrap();
        let plan = |settings: &Settings| {
            mm_actions(
                &state,
                &btc,
                &state.windows[&btc.market.condition_id],
                AT,
                50_000,
                settings,
                &mut Cache::default(),
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 950_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        let maker = plan(&settings)
            .into_iter()
            .find(|action| action.outcome == Outcome::Up && action.role == PaperRole::Maker)
            .unwrap();
        assert!(maker.price_pips < 4700);

        // Force the Maker gate closed to exercise the Taker branch on the same book.
        if let Rules::Mm {
            ref mut min_maker_edge_ppt,
            ..
        } = settings.rules
        {
            *min_maker_edge_ppt = 900_000_000_000;
        }
        let taker = plan(&settings)
            .into_iter()
            .find(|action| action.outcome == Outcome::Up && action.role == PaperRole::Taker)
            .unwrap();
        assert_eq!(taker.price_pips, 4700);
        assert_eq!(taker.size_micros, 17_000_000);

        let signer = crate::wire::signer().unwrap();
        let address = format!("0x{}", hex::encode(signer.address().unwrap()));
        let identity = crate::identity::Identity::from_json(
            &serde_json::to_vec(&serde_json::json!({
                "protocol_version": 3,
                "chain_id": 137,
                "exchange": pm_venue::EXCHANGE_V3,
                "signature_type": 0,
                "maker": address,
                "signer": address
            }))
            .unwrap(),
        )
        .unwrap();
        let sign = |input: &crate::model::Input| {
            crate::wire::build_for_owner(input, &identity, &signer, "offline-fixture")
        };
        let mut input = crate::model::Input {
            post_only: true,
            buy_budget: None,
            id: 1,
            token: btc.market.up_token.clone(),
            side: "BUY".into(),
            price: format!("0.{:04}", maker.price_pips),
            size: format!(
                "{}.{:06}",
                maker.size_micros / 1_000_000,
                maker.size_micros % 1_000_000
            ),
            order_type: "GTC".into(),
            expiration: 0,
            salt: 1,
            timestamp_ms: AT,
            cash_fee_cap: 0,
            share_fee_cap: 0,
        };
        let (body, _, _) = sign(&input).unwrap();
        let maker_wire: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(maker_wire["postOnly"], true);
        assert_eq!(
            maker_wire["order"]["takerAmount"],
            maker.size_micros.to_string()
        );

        input.id = 2;
        input.salt = 2;
        input.post_only = false;
        input.price = "0.47".into();
        input.size = "17".into();
        for kind in ["FAK", "FOK"] {
            input.order_type = kind.into();
            let error = sign(&input).unwrap_err();
            assert!(error
                .to_string()
                .contains("requires collateral-budget accounting"));
        }

        input.order_type = "GTC".into();
        let (body, _, _) = sign(&input).unwrap();
        let crossing_wire: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(crossing_wire["postOnly"], false);
        assert_eq!(crossing_wire["order"]["makerAmount"], "7990000");
        assert_eq!(crossing_wire["order"]["takerAmount"], "17000000");

        input.order_type = "FAK".into();
        input.size.clear();
        input.buy_budget = Some(crate::model::BuyBudgetInput {
            version: 1,
            cash: "7.99".into(),
            tick: "0.01".into(),
        });
        sign(&input).unwrap();
        let budget = input.intent().unwrap().budget().unwrap();
        assert_eq!(budget.minimum_shares().micros(), taker.size_micros);
        let improved_price_pips = 3900;
        let improved_shares =
            budget.cash().micros().checked_mul(10_000).unwrap() / improved_price_pips;
        assert!(improved_shares > settings.risk.window_net_micros);
    }

    #[test]
    fn late_wvm_btc5_limits_new_orders_to_the_confirmed_gap() {
        let mut btc = snapshot(Series::Btc5, 4000, 4100);
        let mut eth = snapshot(Series::Eth5, 4000, 4100);
        let late = START * 1000 + WVM_BTC5_REDUCE_ONLY_FROM_MS;
        for snap in [&mut btc, &mut eth] {
            for book in [&mut snap.up, &mut snap.down].into_iter().flatten() {
                book.bbo_at_ms = late - 1;
                book.depth_at_ms = Some(late - 1);
                book.ask_size_micros = Some(500_000_000);
            }
        }
        let mut state = state(Profile::Wvm, &[&btc, &eth]);
        for row in state.windows.values_mut() {
            row.up.shares_micros = 12_000_000;
            row.up.cost_micros = 5_600_000;
            row.down.shares_micros = 5_000_000;
            row.down.cost_micros = 2_500_000;
        }
        let mut settings = settings(46_000_000_000);
        settings.wvm_btc5_late_reduce_only = true;
        assert!(settings.configure(Profile::Wvm).is_err());
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: 7_500_000,
            take_profit_micros: 15_000_000,
        });
        assert!(settings.configure(Profile::DualMm).is_err());
        settings.configure(Profile::Wvm).unwrap();
        let plan = |state: &State, snap: &Snapshot, at| {
            mm_actions(
                state,
                snap,
                &state.windows[&snap.market.condition_id],
                at,
                50_000,
                &settings,
                &mut Cache::default(),
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 10_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        assert!(plan(&state, &btc, late - 1)
            .iter()
            .any(|a| a.outcome == Outcome::Up));
        assert!(plan(&state, &eth, late)
            .iter()
            .any(|a| a.outcome == Outcome::Up));
        let late_plan = plan(&state, &btc, late);
        assert_eq!(late_plan.len(), 1);
        assert_eq!(late_plan[0].outcome, Outcome::Down);
        assert_eq!(late_plan[0].size_micros, 7_000_000);

        let window = state.windows.get_mut(&btc.market.condition_id).unwrap();
        let market = candidate_id(window);
        let pending = Reservation {
            id: 1,
            market,
            outcome: Outcome::Down,
            remaining_micros: 3_000_000,
            unit_cost_ppt: 600_000_000_000,
            cancel_ready_ms: None,
        };
        assert_eq!(
            remaining_gap(window, market, Outcome::Down, &[pending]),
            4_000_000
        );
        assert_eq!(remaining_gap(window, market, Outcome::Up, &[pending]), 0);
        window.down.shares_micros = window.up.shares_micros;
        assert!(plan(&state, &btc, late).is_empty());
    }

    #[test]
    fn dual_mm_guard_limits_independent_legs_and_protects_a_settlement_floor() {
        let btc = snapshot(Series::Btc5, 4900, 5100);
        let mut state = state(Profile::DualMm, &[&btc]);
        let mut settings = settings(24_000_000_000);
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: 7_500_000,
            take_profit_micros: 15_000_000,
        });
        settings.configure(Profile::DualMm).unwrap();
        let condition = &btc.market.condition_id;
        let plan = |state: &State| {
            mm_actions(
                state,
                &btc,
                &state.windows[condition],
                AT,
                50_000,
                &settings,
                &mut Cache::default(),
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 500_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        let opening_actions = plan(&state);
        assert_eq!(opening_actions.len(), 2);
        assert!(opening_actions.iter().all(|action| {
            action.size_micros < 17_000_000 && order_cost(*action, 50_000).unwrap() <= 7_500_000
        }));

        let row = state.windows.get_mut(condition).unwrap();
        row.up.shares_micros = 34_000_000;
        row.down.shares_micros = 34_000_000;
        row.up.cost_micros = 15_810_000;
        row.down.cost_micros = 17_000_000;
        assert!(plan(&state).is_empty());
    }

    #[test]
    fn wvm_delayed_taker_only_uses_recent_depth_observed_since_submission() {
        let mut settings = settings(46_000_000_000);
        settings.taker_arrival_ms = Some(750);
        assert!(settings.configure(Profile::Wvm).is_err());
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: 7_500_000,
            take_profit_micros: 15_000_000,
        });
        assert!(settings.configure(Profile::DualMm).is_err());
        settings.configure(Profile::Wvm).unwrap();
        assert!(!settings.taker_depth_at_arrival(AT - 1, AT, AT + 750));
        assert!(!settings.taker_depth_at_arrival(AT, AT, AT + 751));
        assert!(!settings.taker_depth_at_arrival(AT + 751, AT, AT + 750));
        assert!(settings.taker_depth_at_arrival(AT + 500, AT, AT + 750));
    }

    #[test]
    fn wvm_candidate_reserves_a_resting_order_without_blocking_other_lanes() {
        let btc = snapshot(Series::Btc5, 4900, 5100);
        let eth = snapshot(Series::Eth5, 4900, 5100);
        let mut state = state(Profile::Wvm, &[&btc, &eth]);
        let mut settings = settings(46_000_000_000);
        settings.settlement_guard = Some(super::super::SettlementGuard {
            window_loss_micros: 17_400_000,
            take_profit_micros: 15_000_000,
        });
        state.apply(serde_json::from_value(serde_json::json!({
            "kind":"execution","point":{"id":1,"at_ms":AT,"input":{
                "kind":"order","token":btc.market.up_token,"side":"BUY","role":"maker",
                "price_pips":4500,"size_micros":17_000_000,"end_ms":btc.market.end_ms().unwrap(),
                "quote":{"bid_pips":4900,"ask_pips":5100,"depth_at_ms":AT},
                "maker_sample":{"recorded_size_micros":17_000_000,"recorded_fill_micros":0,
                    "delay_ms":750,"refused":false},
                "fee_rate_ppm":50000,"full_taker":false,
            }}
        })).unwrap()).unwrap();
        assert!(!state.account.orders().get(&1).unwrap().terminal());
        let plan = |market: &Snapshot| {
            mm_actions(
                &state,
                market,
                &state.windows[&market.market.condition_id],
                AT,
                50_000,
                &settings,
                &mut Cache::default(),
                None,
                || {
                    Ok(FairValue {
                        probability_ppt: 500_000_000_000,
                        reference_prices: None,
                    })
                },
            )
            .unwrap()
        };
        let btc_orders = plan(&btc);
        assert_eq!(btc_orders.len(), 1);
        assert_eq!(btc_orders.first().unwrap().outcome, Outcome::Down);
        assert!(!plan(&eth).is_empty());
    }
}
