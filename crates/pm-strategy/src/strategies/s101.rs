//! Price the next market from its projected opening strike. Incomplete
//! pre-open book coverage suppresses entry. Rejected: borrowing current-window quotes.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub lead_s: u64,
    pub book_lead_s: u64,
    pub model_horizon_s: u64,
    pub min_edge_ppm: i64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            lead_s: 10,
            book_lead_s: 30,
            model_horizon_s: 270,
            min_edge_ppm: 100_000,
        }
    }
}
#[derive(Default)]
pub struct S101(pub Params);
impl Strategy for S101 {
    metadata!("S101", Paper, Take, Enforce, BOTH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 300, BOTH)?;
        let p = self.0;
        let now = ctx.at_ms() / 1000;
        if now != id.t0_s.checked_sub(p.lead_s)? {
            return None;
        }
        let deadline = id.t0_s.checked_sub(p.book_lead_s)?.checked_mul(1000)?;
        if ctx.book_since(w.up)? > deadline || ctx.book_since(w.down)? > deadline {
            return None;
        }
        let (spot, projection) = projection(ctx, id, p.lead_s)?;
        let fv = ctx.normal_fv(id.asset, spot, projection, p.model_horizon_s)?;
        let up_mid = i64::from(ctx.mid(w.up)?);
        let up_edge = i64::from(fv).checked_sub(up_mid)?;
        (up_edge.unsigned_abs() >= u64::try_from(p.min_edge_ppm).ok()?).then_some(take(
            &w,
            up_edge >= 0,
            fv,
        ))
    }
}

pub fn projection(ctx: &Ctx, id: WindowId, lead_s: u64) -> Option<(i64, i64)> {
    let now = id.t0_s.checked_sub(lead_s)?;
    let spot = ctx.spot_at(id.asset, now)?;
    let sum = ctx
        .spot_sum(id.asset, id.t0_s.checked_sub(59)?, now)?
        .checked_add(i128::from(lead_s).checked_mul(i128::from(spot))?)?;
    Some((spot, i64::try_from(sum / 60).ok()?))
}
