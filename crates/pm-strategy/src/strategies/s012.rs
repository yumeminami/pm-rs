//! Lean with the opening spot move when it clears the registered threshold.
//! A missing opening close suppresses the decision. Rejected: backfilling it
//! with the first later observation.
use super::*;

pub struct S012 {
    pub x_bps: u32,
}
impl Default for S012 {
    fn default() -> Self {
        Self { x_bps: 5 }
    }
}
impl Strategy for S012 {
    metadata!("S012", Paper, Take, Enforce, BOTH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        if !(30..=60).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let w = ctx.window(id)?;
        let start = w.time_ms(0)?;
        let (_, opening) = ctx
            .spot_history(id.asset)
            .find(|(at, _)| *at >= start.saturating_sub(1) && *at <= start)?;
        let log = ln_ratio(ctx.latest_spot(id.asset)?, *opening)?;
        if log.unsigned_abs() < u64::from(self.x_bps).checked_mul(100_000)? {
            return None;
        }
        take_side(ctx, w, log >= 0, z(ctx, w)?, 6500)
    }
}
