//! Trade late ETH 15-minute fair value with the horizon's Gamma strike.
//! Missing observations suppress entry. Rejected: sharing the 5-minute strike.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub twap_start_s: u64,
    pub min_edge_ppm: i64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 780,
            end_s: 885,
            twap_start_s: 840,
            min_edge_ppm: 100_000,
        }
    }
}
#[derive(Default)]
pub struct S099(pub Params);
impl Strategy for S099 {
    metadata!("S099", Paper, Take, Enforce, ETH, 900);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 900, ETH)?;
        let p = self.0;
        if !(p.start_s..=p.end_s).contains(&ctx.elapsed(id)?)
            || ctx.strike(&w)?.source != StrikeSource::Gamma
        {
            return None;
        }
        let fv = shifted_fv(
            ctx,
            &w,
            ctx.at_ms() / 1000,
            ctx.latest_spot(id.asset)?,
            p.twap_start_s,
        )?;
        best_take(ctx, &w, fv, p.min_edge_ppm)
    }
}
