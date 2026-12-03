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

#[derive(Default)]
pub(super) struct Cache(BTreeMap<String, (i64, u64)>);

fn candidate_id(window: &Window) -> u64 {
    window
        .market
        .start_s
        .saturating_mul(2)
        .saturating_add(u64::from(window.market.series == Series::Eth5))
}

#[allow(
    clippy::too_many_arguments,
    reason = "Bundled stream snapshot with an explicit portfolio"
)]
fn mm_actions(
    state: &State,
    snap: &Snapshot,
    window: &Window,
    at: u64,
    fee: u32,
    settings: &Settings,
    workers: &mut Workers,
    cache: &mut Cache,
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
    if !snap.supports_twap60 {
        return Ok(Vec::new());
    }
    cache.0.retain(|key, (_, time)| {
        key == &snap.market.condition_id || at.saturating_sub(*time) < 600_000
    });
    let key = &snap.market.condition_id;
    let fair = match cache.0.get(key).copied() {
        Some((v, stamp)) if at.saturating_sub(stamp) < fair_refresh_ms => Some((v, stamp)),
        _ => {
            let up = snap.up.as_ref().ok_or(Error::Invalid("paper up quote"))?;
            let model = workers
                .fair(snap.market.series, snap.market.start_s, at)
                .and_then(|model| {
                    strategy::shrink(model, up.bid_pips?, up.ask_pips?, shrink_ppt).ok()
                });
            if let Some(value) = model {
                cache.0.insert(key.clone(), (value, at));
            } else {
                cache.0.remove(key);
            }
            model.map(|value| (value, at))
        }
    };
    let Some((fair, stamp)) = fair else {
        return Ok(Vec::new());
    };
    let profile = PaperMmProfile {
        strategy: if matches!(state.profile, Profile::Wvm) {
            PaperMmStrategy::Wvm
        } else {
            PaperMmStrategy::DualMm
        },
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
    let mut positions = state
        .windows
        .values()
        .filter(|row| row.payout.is_none())
        .map(|row| Position {
            market: candidate_id(row),
            up_micros: row.up.shares_micros,
            down_micros: row.down.shares_micros,
            cost_micros: row.up.cost_micros.saturating_add(row.down.cost_micros),
        })
        .collect::<Vec<_>>();
    let mut actions = Vec::new();
    let market = candidate_id(window);
    let credits = state
        .rebates
        .as_ref()
        .map(|rebates| rebates.credits_total())
        .transpose()?
        .unwrap_or_default();
    for role in [PaperRole::Maker, PaperRole::Taker] {
        for outcome in [Outcome::Up, Outcome::Down] {
            let quote = snap
                .quote(outcome)
                .ok_or(Error::Invalid("paper MM quote"))?;
            let lane = PaperMmLane {
                context: Context {
                    market,
                    outcome,
                    now_ms: at,
                    fair_value_ppt: Some(fair),
                    fair_value_at_ms: stamp,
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
                credits_micros: 0,
                elapsed_ms: at.saturating_sub(window.market.start_ms()?),
                taker_taken: if outcome == Outcome::Up {
                    window.took_up
                } else {
                    window.took_down
                },
            };
            let portfolio = Portfolio {
                positions: &positions,
                reservations: &[],
                realized_micros: state.realized_micros.saturating_add(credits),
            };
            let action = strategy::paper_mm_signal(lane, profile, portfolio, role)
                .map_err(|_| Error::Invalid("paper MM signal"))?;
            if let Some(action) = action {
                if let (PaperRole::Taker, Some(position)) =
                    (role, positions.iter_mut().find(|row| row.market == market))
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
        Rules::Mm { .. } => return mm_actions(state, snap, row, at, fee, settings, workers, cache),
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
