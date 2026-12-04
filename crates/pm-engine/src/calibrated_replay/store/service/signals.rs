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
pub(super) struct Cache {
    fair_values: BTreeMap<String, (i64, u64)>,
    btc_quotes: Vec<Reservation>,
    eth_quotes: Vec<Reservation>,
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
    read_model: impl FnOnce() -> Option<i64>,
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
    let elapsed = at.saturating_sub(window.market.start_ms()?);
    let policy = if matches!(state.profile, Profile::Wvm) {
        if !(30_000..=270_000).contains(&elapsed) {
            return Ok(Vec::new());
        }
        PaperMmStrategy::Wvm
    } else {
        PaperMmStrategy::DualMm
    };
    if !snap.supports_twap60 || snap.market.start_s < 1_786_665_600 {
        return Ok(Vec::new());
    }
    cache.fair_values.retain(|key, (_, time)| {
        key == &snap.market.condition_id || at.saturating_sub(*time) < 600_000
    });
    let key = &snap.market.condition_id;
    let fair = match cache.fair_values.get(key).copied() {
        Some((v, stamp)) if at.saturating_sub(stamp) < fair_refresh_ms => Some((v, stamp)),
        _ => {
            let model = snap.up.as_ref().and_then(|up| {
                strategy::shrink(read_model()?, up.bid_pips?, up.ask_pips?, shrink_ppt).ok()
            });
            if let Some(value) = model {
                cache.fair_values.insert(key.clone(), (value, at));
            } else {
                cache.fair_values.remove(key);
            }
            model.map(|value| (value, at))
        }
    };
    let Some((fair, stamp)) = fair else {
        return Ok(Vec::new());
    };
    let profile = PaperMmProfile {
        strategy: policy,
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
    let mut reserves = cache
        .btc_quotes
        .iter()
        .chain(&cache.eth_quotes)
        .copied()
        .filter(|r| {
            state
                .windows
                .values()
                .any(|row| row.payout.is_none() && candidate_id(row) == r.market)
        })
        .collect::<Vec<_>>();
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
            let Some(quote) = snap.quote(outcome).filter(|book| book.fresh(at)) else {
                continue;
            };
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
            let action = strategy::paper_mm_signal(lane, profile, portfolio, role)
                .map_err(|_| Error::Invalid("paper MM signal"))?;
            if let Some(action) = action {
                if role == PaperRole::Maker {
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
        return mm_actions(state, snap, row, at, fee, settings, cache, || {
            workers.fair(snap.market.series, snap.market.start_s, at)
        });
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
                || Some(500_000_000_000),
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
            || Some(950_000_000_000),
        )
        .unwrap();
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|action| action.role == PaperRole::Maker));
    }
}
