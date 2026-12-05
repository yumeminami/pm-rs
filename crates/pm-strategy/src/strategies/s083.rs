//! Project lagging ETH spot from a BTC jump. Missing either asset suppresses
//! entry. Rejected: projecting against an opposing ETH move.
use super::*;
use crate::fixed::exp_ppb;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub lag_s: u64,
    pub jump_floor_ppb: u64,
    pub sigma_multiple_ppm: u32,
    pub max_eth_fraction_ppm: i64,
    pub beta_ppm: i64,
    pub adjustment_ppm: i64,
    pub twap_start_s: u64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 30,
            end_s: 270,
            lag_s: 5,
            jump_floor_ppb: 500_000,
            sigma_multiple_ppm: 3_000_000,
            max_eth_fraction_ppm: 400_000,
            beta_ppm: 1_000_000,
            adjustment_ppm: 500_000,
            twap_start_s: 240,
        }
    }
}
#[derive(Default)]
pub struct S083(pub Params);
impl Strategy for S083 {
    metadata!("S083", Paper, Take, Enforce, ETH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 300, ETH)?;
        let p = self.0;
        if !(p.start_s..=p.end_s).contains(&ctx.elapsed(id)?) || ctx.spot_paused(Asset::Btc) {
            return None;
        }
        ctx.composite(Asset::Btc)?;
        let now = ctx.at_ms() / 1000;
        let btc = jump(ctx, Asset::Btc, now, p.lag_s)?;
        let eth = jump(ctx, Asset::Eth, now, p.lag_s)?;
        if u128::from(btc.unsigned_abs())
            < jump_threshold(
                ctx,
                Asset::Btc,
                p.lag_s,
                p.jump_floor_ppb,
                p.sigma_multiple_ppm,
            )?
            || (eth != 0 && eth.signum() != btc.signum())
            || i128::from(eth.unsigned_abs()).checked_mul(1_000_000)?
                > i128::from(btc.unsigned_abs()).checked_mul(i128::from(p.max_eth_fraction_ppm))?
        {
            return None;
        }
        let adjustment = btc
            .checked_mul(p.beta_ppm)?
            .checked_div(1_000_000)?
            .checked_sub(eth)?
            .checked_mul(p.adjustment_ppm)?
            .checked_div(1_000_000)?;
        let spot = i64::try_from(
            i128::from(ctx.spot_at(Asset::Eth, now)?)
                .checked_mul(i128::from(exp_ppb(adjustment)?))?
                / 1_000_000_000,
        )
        .ok()?;
        Some(take(
            &w,
            btc > 0,
            shifted_fv(ctx, &w, now, spot, p.twap_start_s)?,
        ))
    }
}
