//! Decision rules pinned to the three BTC5-only Python paper profiles.
//! The caller owns market freshness, scheduling, order admission and fills.
use super::{add, div, mul, sub, Error, Outcome, Result};
use alloc::{vec, vec::Vec};
use pm_types::Side;

const MICRO: i128 = 1_000_000;
const PIP_TO_PICO: i128 = 100_000_000;
const CENT_SHARE: i128 = 10_000;
const TENTH_SHARE: i128 = 100_000;
const PYTHON_TOLERANCE: i128 = 1_000;

#[derive(Clone, Copy, Debug)]
pub struct PaperLeg {
    pub bid_pips: u32,
    pub ask_pips: u32,
    pub shares_micros: i64,
    pub cost_picos: i64,
}

impl PaperLeg {
    fn validate(self) -> Result<()> {
        if self.bid_pips == 0
            || self.bid_pips >= self.ask_pips
            || self.ask_pips >= 10_000
            || self.shares_micros < 0
            || self.cost_picos < 0
        {
            return Err(Error::Range);
        }
        Ok(())
    }
    fn shares(self) -> i128 {
        self.shares_micros.into()
    }
    fn cost(self) -> i128 {
        self.cost_picos.into()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PaperSignal {
    pub up: PaperLeg,
    pub down: PaperLeg,
    pub elapsed_ms: u64,
    pub tick_pips: u32,
    pub fee_rate_ppm: u32,
}

impl PaperSignal {
    fn validate(self) -> Result<()> {
        self.up.validate()?;
        self.down.validate()?;
        if self.tick_pips == 0 || self.tick_pips >= 10_000 || i128::from(self.fee_rate_ppm) > MICRO
        {
            return Err(Error::Range);
        }
        Ok(())
    }

    fn sides(self) -> [(Outcome, PaperLeg, PaperLeg); 2] {
        [
            (Outcome::Up, self.up, self.down),
            (Outcome::Down, self.down, self.up),
        ]
    }

    fn heavy(self) -> (Outcome, PaperLeg, Outcome, PaperLeg) {
        if self.up.shares_micros > self.down.shares_micros {
            (Outcome::Up, self.up, Outcome::Down, self.down)
        } else {
            (Outcome::Down, self.down, Outcome::Up, self.up)
        }
    }

    // Fee per whole share in picos. The deployed fee rates are exact on this grid.
    fn fee_unit(self, pips: u32) -> Result<i128> {
        // 10^12 / (10^4 * 10^4 * 10^6) = 1/100.
        div(
            mul(
                mul(i128::from(self.fee_rate_ppm), i128::from(pips))?,
                sub(10_000, i128::from(pips))?,
            )?,
            100,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaperRole {
    Maker,
    Taker,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaperAction {
    pub outcome: Outcome,
    pub side: Side,
    pub price_pips: u32,
    pub size_micros: i64,
    pub role: PaperRole,
    pub reason: &'static str,
}

fn action(
    outcome: Outcome,
    side: Side,
    price_pips: u32,
    shares: i128,
    role: PaperRole,
    reason: &'static str,
) -> Result<PaperAction> {
    Ok(PaperAction {
        outcome,
        side,
        price_pips,
        size_micros: i64::try_from(grid(shares, CENT_SHARE)?).map_err(|_| Error::Overflow)?,
        role,
        reason,
    })
}

fn grid(value: i128, step: i128) -> Result<i128> {
    mul(value.checked_div_euclid(step).ok_or(Error::Overflow)?, step)
}

fn notional(quantity: i128, price_pips: u32) -> Result<i128> {
    mul(mul(quantity, price_pips.into())?, 100)
}

pub fn bosona_g2(input: PaperSignal) -> Result<Vec<PaperAction>> {
    input.validate()?;
    let tick = input.tick_pips;
    if !matches!(tick, 10 | 100) {
        return Ok(Vec::new());
    }
    let mut orders = Vec::new();
    for (outcome, own, other) in input.sides() {
        let deficit = sub(other.shares(), own.shares())?;
        let reducing = deficit > 1;
        if !(3_000..if reducing { 290_000 } else { 240_000 }).contains(&input.elapsed_ms)
            || deficit <= -4_999_999
        {
            continue;
        }
        let price = own.bid_pips.saturating_sub(100);
        let price = price.saturating_sub(price.checked_rem(tick).ok_or(Error::Range)?);
        let quantity = if reducing {
            deficit.min(5_000_000)
        } else {
            add(5_000_000, deficit)?.max(0)
        };
        if price >= tick
            && price < own.ask_pips
            && quantity >= 5_000_000
            && add(own.cost(), notional(quantity, price)?)?
                <= add(10_000_000_000_000, PYTHON_TOLERANCE)?
        {
            orders.push(action(
                outcome,
                Side::Buy,
                price,
                quantity,
                PaperRole::Maker,
                if reducing { "reduce" } else { "open" },
            )?);
        }
    }
    Ok(orders)
}

/// Effective parameters of ASK FOR APPROVAL, including the inherited window clock.
#[derive(Clone, Copy, Debug)]
pub struct AskProfile {
    pub duration_ms: u64,
    pub action_age_ms: Option<u64>,
    pub interval_ms: u64,
    pub halted: bool,
    pub minimum_micros: i64,
    pub clip_micros: i64,
    pub hedge_ratio_ppm: u32,
    pub direction_ppm: u32,
    pub pair_target_pips: u32,
    pub take_profit_pips: u32,
    pub stop_loss_pips: u32,
    pub flatten_before_ms: u64,
}

pub fn ask_v3(input: PaperSignal, profile: AskProfile) -> Result<Vec<PaperAction>> {
    input.validate()?;
    if profile.clip_micros <= 0
        || profile.minimum_micros <= 0
        || profile.hedge_ratio_ppm > 1_000_000
        || !(500_000..=1_000_000).contains(&profile.direction_ppm)
        || [
            profile.pair_target_pips,
            profile.take_profit_pips,
            profile.stop_loss_pips,
        ]
        .into_iter()
        .any(|value| value > 10_000)
    {
        return Err(Error::Range);
    }
    if input.elapsed_ms >= profile.duration_ms
        || profile
            .action_age_ms
            .is_some_and(|age| age < profile.interval_ms)
    {
        return Ok(Vec::new());
    }
    let left = profile.duration_ms.saturating_sub(input.elapsed_ms);
    let cutoff = left <= profile.flatten_before_ms;
    let (held_side, held, other_side, other) = input.heavy();
    let excess = sub(held.shares(), other.shares())?;
    let basis = mul(held.cost(), MICRO)?;
    let target = mul(profile.pair_target_pips.into(), PIP_TO_PICO)?;
    let clip = i128::from(profile.clip_micros);
    if excess >= i128::from(profile.minimum_micros) {
        let sale_unit = sub(
            mul(held.bid_pips.into(), PIP_TO_PICO)?,
            input.fee_unit(held.bid_pips)?,
        )?;
        let gain = sub(mul(sale_unit, held.shares())?, basis)?;
        let profit = mul(
            mul(profile.take_profit_pips.into(), PIP_TO_PICO)?,
            held.shares(),
        )?;
        let max_loss = mul(
            mul(profile.stop_loss_pips.into(), PIP_TO_PICO)?,
            held.shares(),
        )?;
        if cutoff || gain >= profit || gain <= sub(0, max_loss)? {
            let reason = if cutoff {
                "close_directional_residual"
            } else if gain >= profit {
                "directional_take_profit"
            } else {
                "directional_stop_loss"
            };
            return Ok(vec![action(
                held_side,
                Side::Sell,
                held.bid_pips,
                excess,
                PaperRole::Taker,
                reason,
            )?]);
        }
        let buy_unit = add(
            mul(other.ask_pips.into(), PIP_TO_PICO)?,
            input.fee_unit(other.ask_pips)?,
        )?;
        if basis < mul(sub(target, buy_unit)?, held.shares())? {
            return Ok(vec![action(
                other_side,
                Side::Buy,
                other.ask_pips,
                excess.min(clip),
                PaperRole::Taker,
                "hedge_residual_below_pair_cap",
            )?]);
        }
    }
    // Source opening range includes the first millisecond at 30 s and excludes the last 30 s.
    if profile.halted || cutoff || input.elapsed_ms < 30_000 || left <= 30_000 {
        return Ok(Vec::new());
    }
    let asks = add(input.up.ask_pips.into(), input.down.ask_pips.into())?;
    let bids = add(input.up.bid_pips.into(), input.down.bid_pips.into())?;
    let fees = add(
        input.fee_unit(input.up.ask_pips)?,
        input.fee_unit(input.down.ask_pips)?,
    )?;
    if add(mul(asks, PIP_TO_PICO)?, fees)? < target {
        return input
            .sides()
            .into_iter()
            .map(|(outcome, own, _)| {
                action(
                    outcome,
                    Side::Buy,
                    own.ask_pips,
                    clip,
                    PaperRole::Taker,
                    "taker_pair_arbitrage",
                )
            })
            .collect();
    }
    if bids >= i128::from(profile.pair_target_pips) {
        return Ok(Vec::new());
    }
    let threshold = mul(add(bids, asks)?, profile.direction_ppm.into())?;
    let hedge = div(mul(clip, profile.hedge_ratio_ppm.into())?, MICRO)?;
    let up = mul(
        add(input.up.bid_pips.into(), input.up.ask_pips.into())?,
        MICRO,
    )?;
    let down = mul(
        add(input.down.bid_pips.into(), input.down.ask_pips.into())?,
        MICRO,
    )?;
    let (up_qty, down_qty, reason) = if up >= threshold {
        (clip, hedge, "maker_pair_directional_up")
    } else if down >= threshold {
        (hedge, clip, "maker_pair_directional_down")
    } else {
        (clip, clip, "maker_pair_balanced")
    };
    Ok(vec![
        action(
            Outcome::Up,
            Side::Buy,
            input.up.bid_pips,
            up_qty,
            PaperRole::Maker,
            reason,
        )?,
        action(
            Outcome::Down,
            Side::Buy,
            input.down.bid_pips,
            down_qty,
            PaperRole::Maker,
            reason,
        )?,
    ])
}

fn round_even(numerator: i128, denominator: i128) -> Result<i128> {
    let rounded = div(numerator, denominator)?;
    let remainder = numerator.checked_rem(denominator).ok_or(Error::Overflow)?;
    let doubled = mul(remainder, 2)?;
    if doubled > denominator || (doubled == denominator && rounded & 1 != 0) {
        add(rounded, 1)
    } else {
        Ok(rounded)
    }
}

fn floor_price(pips: u32, tick: u32) -> u32 {
    pips.saturating_sub(pips.checked_rem(tick).unwrap_or_default())
}

pub fn hydrogen_v2(input: PaperSignal) -> Result<Vec<PaperAction>> {
    input.validate()?;
    if !(4_000..288_000).contains(&input.elapsed_ms) {
        return Ok(Vec::new());
    }
    let sweep = input.elapsed_ms >= 270_000;
    let (_, heavy, light_side, light) = input.heavy();
    let excess = sub(heavy.shares(), light.shares())?;
    if excess > 500_000 {
        return hydrogen_hedge(input, heavy, light_side, light, excess, sweep);
    }
    if sweep {
        return Ok(Vec::new());
    }
    let tick = input.tick_pips.max(100);
    let opening_price = |leg: PaperLeg| {
        if !(700..=5800).contains(&leg.bid_pips) {
            return None;
        }
        let quote = if leg.bid_pips <= 4500 {
            leg.bid_pips
        } else {
            leg.bid_pips.saturating_sub(100).min(4700)
        };
        let quote = floor_price(quote, tick);
        (700..=4700).contains(&quote).then_some(quote)
    };
    let mut orders = Vec::new();
    for (outcome, own, other) in input.sides() {
        let Some(price) = opening_price(own) else {
            continue;
        };
        if price > 4500 && opening_price(other).is_none() {
            continue;
        }
        // The source's maximum maker quote is 47c on each side. The combined
        // price clamp at 96.5c in its opening branch cannot bind.
        let shares = round_even(
            sub(mul(33, 3800)?, mul(25, sub(price.min(4500).into(), 700)?)?)?,
            3800,
        )?;
        let desired = mul(shares, MICRO)?;
        let quantity = hydrogen_opening_quantity(own, other, price, desired)?;
        if quantity < MICRO {
            continue;
        }
        let held = add(own.shares(), quantity)?;
        let needed = sub(held, other.shares())?.max(0);
        let budget = sub(
            notional(held, 9850)?,
            add(add(own.cost(), notional(quantity, price)?)?, other.cost())?,
        )?;
        if needed > 0
            && mul(budget, MICRO)? < mul(needed, sub(mul(700, PIP_TO_PICO)?, PYTHON_TOLERANCE)?)?
        {
            continue;
        }
        orders.push(action(
            outcome,
            Side::Buy,
            price,
            quantity,
            PaperRole::Maker,
            "balanced-open",
        )?);
    }
    // Stable price sort preserves Up before Down at the same quote.
    orders.sort_by_key(|order| order.price_pips);
    Ok(orders)
}

fn hydrogen_opening_quantity(
    own: PaperLeg,
    other: PaperLeg,
    price: u32,
    desired: i128,
) -> Result<i128> {
    let within_cap = |quantity| -> Result<bool> {
        let held = add(own.shares(), quantity)?;
        let excess = sub(held, other.shares())?.max(0);
        let cost = add(own.cost(), notional(quantity, price)?)?;
        Ok(mul(cost, excess)? <= mul(add(6_000_000_000_000, PYTHON_TOLERANCE)?, held)?)
    };
    if within_cap(desired)? {
        return Ok(desired);
    }
    let mut lower = 0;
    let mut upper = div(desired, TENTH_SHARE)?;
    while sub(upper, lower)? > 1 {
        let mid = div(add(lower, upper)?, 2)?;
        if within_cap(mul(mid, TENTH_SHARE)?)? {
            lower = mid;
        } else {
            upper = mid;
        }
    }
    mul(lower, TENTH_SHARE)
}

fn hydrogen_hedge(
    input: PaperSignal,
    heavy: PaperLeg,
    light_side: Outcome,
    light: PaperLeg,
    excess: i128,
    sweep: bool,
) -> Result<Vec<PaperAction>> {
    let quantity = grid(mul(round_even(excess, 100)?, 100)?, CENT_SHARE)?;
    let ask = light.ask_pips;
    let fee_numerator = mul(
        mul(
            mul(input.fee_rate_ppm.into(), ask.into())?,
            sub(10_000, ask.into())?,
        )?,
        quantity,
    )?;
    let fee_denominator = 100_000_000_000_000;
    let fee_micros = div(
        add(fee_numerator, sub(fee_denominator, 1)?)?,
        fee_denominator,
    )?;
    let cost = add(notional(quantity, ask)?, mul(fee_micros, MICRO)?)?;
    let cap = if sweep { 9950 } else { 9650 };
    let cap_per_share = add(mul(cap, PIP_TO_PICO)?, PYTHON_TOLERANCE)?;
    let room = sub(
        mul(cap_per_share, heavy.shares())?,
        mul(heavy.cost(), MICRO)?,
    )?;
    if (700..=9850).contains(&ask)
        && mul(mul(cost, MICRO)?, heavy.shares())? <= mul(room, quantity)?
        && mul(mul(add(light.cost(), cost)?, MICRO)?, heavy.shares())?
            <= mul(room, add(light.shares(), quantity)?)?
    {
        return Ok(vec![action(
            light_side,
            Side::Buy,
            ask,
            quantity,
            PaperRole::Taker,
            if sweep {
                "sweep-taker"
            } else {
                "balance-topup"
            },
        )?]);
    }
    let cap = if sweep { 9950 } else { 9850 };
    let heavy_room = sub(notional(heavy.shares(), cap)?, heavy.cost())?;
    let marginal = div(heavy_room, mul(heavy.shares(), 100)?)?;
    let cumulative = div(sub(heavy_room, light.cost())?, mul(quantity, 100)?)?;
    let quote = marginal
        .min(cumulative)
        .min(9850)
        .min(i128::from(light.bid_pips));
    if quote < 700 {
        return Ok(Vec::new());
    }
    let price = floor_price(
        u32::try_from(quote).map_err(|_| Error::Range)?,
        input.tick_pips.max(100),
    );
    if price < 700 {
        return Ok(Vec::new());
    }
    Ok(vec![action(
        light_side,
        Side::Buy,
        price,
        quantity,
        PaperRole::Maker,
        if sweep { "sweep" } else { "hedge-leg" },
    )?])
}
