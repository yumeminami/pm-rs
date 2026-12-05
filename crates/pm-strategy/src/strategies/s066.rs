//! Buy a spot jump when fair value leads the Up midpoint. Missing lagged
//! observations suppress entry. Rejected: treating a stale book as a lag signal.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub lag_s: u64,
    pub jump_floor_ppb: u64,
    pub sigma_multiple_ppm: u32,
    pub max_dispersion_bp_ppm: u64,
    pub min_fv_move_ppm: i64,
    pub max_catchup_fraction_ppm: i64,
    pub twap_start_s: u64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 20,
            end_s: 270,
            lag_s: 3,
            jump_floor_ppb: 400_000,
            sigma_multiple_ppm: 3_000_000,
            max_dispersion_bp_ppm: 3_000_000,
            min_fv_move_ppm: 60_000,
            max_catchup_fraction_ppm: 500_000,
            twap_start_s: 240,
        }
    }
}
#[derive(Default)]
pub struct S066(pub Params);
impl Strategy for S066 {
    metadata!("S066", Paper, Take, Enforce, BOTH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 300, BOTH)?;
        let p = self.0;
        let t = ctx.elapsed(id)?;
        let composite = ctx.composite(id.asset)?;
        if !(p.start_s..=p.end_s).contains(&t)
            || composite.dispersion_bp_ppm > p.max_dispersion_bp_ppm
        {
            return None;
        }
        let now = ctx.at_ms() / 1000;
        let then = now.checked_sub(p.lag_s)?;
        let j = jump(ctx, id.asset, now, p.lag_s)?;
        if u128::from(j.unsigned_abs())
            < jump_threshold(
                ctx,
                id.asset,
                p.lag_s,
                p.jump_floor_ppb,
                p.sigma_multiple_ppm,
            )?
        {
            return None;
        }
        let fv = shifted_fv(ctx, &w, now, ctx.spot_at(id.asset, now)?, p.twap_start_s)?;
        let old = shifted_fv(ctx, &w, then, ctx.spot_at(id.asset, then)?, p.twap_start_s)?;
        let move_fv = i64::from(fv)
            .checked_sub(i64::from(old))?
            .checked_mul(j.signum())?;
        let move_mid = i64::from(ctx.mid(w.up)?)
            .checked_sub(i64::from(ctx.mid_at(w.up, then)?))?
            .checked_mul(j.signum())?;
        (move_fv >= p.min_fv_move_ppm
            && move_mid.checked_mul(1_000_000)?
                <= move_fv.checked_mul(p.max_catchup_fraction_ppm)?)
        .then_some(take(&w, j > 0, fv))
    }
}
