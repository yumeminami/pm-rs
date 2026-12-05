//! Trade early strike divergence above a full-window volatility threshold.
//! Missing model inputs suppress entries. Rejected: substituting regional or
//! later spot data for the strike.
use super::*;

pub struct S089 {
    pub x_ppm: u32,
}
impl Default for S089 {
    fn default() -> Self {
        Self { x_ppm: 200_000 }
    }
}
impl Strategy for S089 {
    metadata!("S089", Paper, Take, Enforce, BOTH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        if !(15..=45).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let w = ctx.window(id)?;
        let log = ln_ratio(ctx.latest_spot(id.asset)?, w.k_micros?)?;
        if !threshold(log, sigma_scaled(ctx, id.asset, 300)?, self.x_ppm)? {
            return None;
        }
        take_side(ctx, w, log >= 0, z(ctx, w)?, 9999)
    }
}
