//! Register the wave-1 signals and share their model calculations. Missing
//! observations suppress a signal. Rejected: implicit model defaults for
//! absent spot history or strike.
use crate::{
    event::*,
    fixed::{isqrt, ln_ratio},
    market::Ctx,
    strategy::*,
};
use alloc::boxed::Box;

pub mod s002;
pub mod s018;
pub mod s019;
pub mod s021;
pub mod s022;
pub mod s024;
pub mod s029;
pub mod s034;
pub mod s035;
pub mod s066;
pub mod s068;
pub mod s077;
pub mod s083;
pub mod s099;
pub mod s101;

pub const IDS: &[&str] = &[
    "S002", "S018", "S019", "S021", "S022", "S024", "S029", "S034", "S035", "S066", "S068", "S077",
    "S083", "S099", "S101",
];
const BOTH: &[Asset] = &[Asset::Btc, Asset::Eth];

macro_rules! metadata {
    ($id:literal, $tier:ident, $style:ident, $gate:ident, $assets:expr) => {
        metadata!($id, $tier, $style, $gate, $assets, 300);
    };
    ($id:literal, $tier:ident, $style:ident, $gate:ident, $assets:expr, $horizon:literal) => {
        fn id(&self) -> StrategyId {
            StrategyId($id)
        }
        fn spec(&self) -> &StrategySpec {
            static SPEC: StrategySpec = StrategySpec {
                horizon_s: $horizon,
                ..StrategySpec::new(Tier::$tier, Style::$style, GateMode::$gate, $assets)
            };
            &SPEC
        }
    };
}
use metadata;

pub fn by_id(id: &str) -> Option<Box<dyn Strategy>> {
    Some(match id {
        "S002" => Box::new(s002::S002),
        "S018" => Box::new(s018::S018),
        "S019" => Box::new(s019::S019),
        "S021" => Box::new(s021::S021::default()),
        "S022" => Box::new(s022::S022::default()),
        "S024" => Box::new(s024::S024::default()),
        "S029" => Box::new(s029::S029::default()),
        "S034" => Box::new(s034::S034),
        "S035" => Box::new(s035::S035),
        "S066" => Box::new(s066::S066::default()),
        "S068" => Box::new(s068::S068::default()),
        "S077" => Box::new(s077::S077::default()),
        "S083" => Box::new(s083::S083::default()),
        "S099" => Box::new(s099::S099::default()),
        "S101" => Box::new(s101::S101::default()),
        _ => return None,
    })
}

const ETH: &[Asset] = &[Asset::Eth];

fn healthy(ctx: &Ctx, id: WindowId, horizon: u32, assets: &[Asset]) -> Option<Window> {
    let w = *ctx.window(id)?;
    if w.len_s != horizon
        || !assets.contains(&id.asset)
        || ctx.spot_paused(id.asset)
        || ctx.clock_paused()
    {
        return None;
    }
    ctx.composite(id.asset)?;
    ctx.mid(w.up)?;
    ctx.mid(w.down)?;
    Some(w)
}

fn shifted_fv(ctx: &Ctx, w: &Window, second: u64, spot: i64, twap_start_s: u64) -> Option<u32> {
    ctx.fv(
        w,
        second,
        spot,
        second.checked_sub(w.id.t0_s)? >= twap_start_s,
    )
}

fn jump(ctx: &Ctx, asset: Asset, now: u64, seconds: u64) -> Option<i64> {
    ln_ratio(
        ctx.spot_at(asset, now)?,
        ctx.spot_at(asset, now.checked_sub(seconds)?)?,
    )
}

fn jump_threshold(
    ctx: &Ctx,
    asset: Asset,
    seconds: u64,
    floor_ppb: u64,
    multiple_ppm: u32,
) -> Option<u128> {
    let root = isqrt(u128::from(seconds).checked_mul(1_000_000_000_000)?);
    let sigma = ctx
        .sigma_ppb(asset)?
        .checked_mul(root)?
        .checked_mul(u128::from(multiple_ppm))?
        .div_ceil(1_000_000_000_000);
    Some(u128::from(floor_ppb).max(sigma))
}

fn probability(up: bool, fv_up: u32) -> u32 {
    if up {
        fv_up
    } else {
        1_000_000_u32.saturating_sub(fv_up)
    }
}

fn take(w: &Window, up: bool, fv_up: u32) -> Intent {
    Intent::Take {
        token: if up { w.up } else { w.down },
        p_model_ppm: Some(probability(up, fv_up)),
    }
}

fn edge(ctx: &Ctx, w: &Window, up: bool, fv_up: u32) -> Option<i64> {
    let pm = ctx.mid(if up { w.up } else { w.down })?;
    i64::from(probability(up, fv_up)).checked_sub(i64::from(pm))
}

fn best_value(ctx: &Ctx, w: &Window, fv_up: u32) -> Option<(bool, i64)> {
    let up = edge(ctx, w, true, fv_up)?;
    let down = edge(ctx, w, false, fv_up)?;
    Some(if up >= down {
        (true, up)
    } else {
        (false, down)
    })
}

fn best_take(ctx: &Ctx, w: &Window, fv_up: u32, min_ppm: i64) -> Option<Intent> {
    let (up, edge) = best_value(ctx, w, fv_up)?;
    (edge >= min_ppm).then_some(take(w, up, fv_up))
}

fn floor_tick(price: u32, tick: u32) -> Option<u32> {
    price.checked_div(tick)?.checked_mul(tick)
}
