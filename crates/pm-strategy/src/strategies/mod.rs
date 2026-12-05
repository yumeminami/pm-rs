//! Register the wave-1 signals and share their model calculations. Missing
//! observations suppress a signal. Rejected: implicit model defaults for
//! absent spot history or strike.
use crate::{
    event::*,
    fixed::{isqrt, ln_ratio, phi},
    market::Ctx,
    strategy::*,
};
use alloc::boxed::Box;

pub mod s002;
pub mod s009;
pub mod s012;
pub mod s014;
pub mod s018;
pub mod s019;
pub mod s034;
pub mod s035;
pub mod s089;

pub const IDS: &[&str] = &[
    "S002", "S009", "S010", "S012", "S014", "S018", "S019", "S034", "S035", "S089",
];
const BOTH: &[Asset] = &[Asset::Btc, Asset::Eth];

macro_rules! metadata {
    ($id:literal, $tier:ident, $style:ident, $gate:ident, $assets:expr) => {
        fn id(&self) -> StrategyId {
            StrategyId($id)
        }
        fn spec(&self) -> &StrategySpec {
            static SPEC: StrategySpec =
                StrategySpec::new(Tier::$tier, Style::$style, GateMode::$gate, $assets);
            &SPEC
        }
    };
}
use metadata;

pub fn by_id(id: &str) -> Option<Box<dyn Strategy>> {
    Some(match id {
        "S002" => Box::new(s002::S002),
        "S009" => Box::new(s009::S009::btc_eth()),
        "S010" => Box::new(s009::S009::eth()),
        "S012" => Box::new(s012::S012::default()),
        "S014" => Box::new(s014::S014::default()),
        "S018" => Box::new(s018::S018),
        "S019" => Box::new(s019::S019),
        "S034" => Box::new(s034::S034),
        "S035" => Box::new(s035::S035),
        "S089" => Box::new(s089::S089::default()),
        _ => return None,
    })
}

fn sigma_scaled(ctx: &Ctx, asset: Asset, seconds: u64) -> Option<u128> {
    let root_ppm = isqrt(u128::from(seconds).checked_mul(1_000_000_000_000)?);
    let sigma = ctx.sigma_ppb(asset)?;
    sigma.checked_mul(root_ppm)
}

fn z(ctx: &Ctx, w: &Window) -> Option<i64> {
    let spot = ctx.latest_spot(w.id.asset)?;
    let log = ln_ratio(spot, w.k_micros?)?;
    let remaining = u64::from(w.len_s).checked_sub(ctx.elapsed(w.id)?)?;
    let sigma = i128::try_from(sigma_scaled(ctx, w.id.asset, remaining)?).ok()?;
    i64::try_from(
        i128::from(log)
            .checked_mul(1_000_000_000_000)?
            .checked_div(sigma)?,
    )
    .ok()
}

fn take_side(ctx: &Ctx, w: &Window, up: bool, z: i64, ask_cap: u32) -> Option<Intent> {
    let token = if up { w.up } else { w.down };
    if ctx.book(token)?.1.best_ask()? > ask_cap {
        return None;
    }
    let direction = if up { z } else { z.saturating_neg() };
    Some(Intent::Take {
        token,
        p_model_ppm: Some(phi(direction)),
    })
}

fn threshold(log_ppb: i64, sigma_scaled: u128, multiplier_ppm: u32) -> Option<bool> {
    let lhs = u128::from(log_ppb.unsigned_abs()).checked_mul(1_000_000_000_000)?;
    Some(lhs >= sigma_scaled.checked_mul(u128::from(multiplier_ppm))?)
}
