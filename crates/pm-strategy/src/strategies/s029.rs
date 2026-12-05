//! Trade late ETH TWAP divergence against a Gamma strike. Missing Gamma
//! suppresses entry. Rejected: substituting a proxy for the required strike.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub max_dispersion_bp_ppm: u64,
    pub min_edge_ppm: i64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 250,
            end_s: 285,
            max_dispersion_bp_ppm: 3_000_000,
            min_edge_ppm: 100_000,
        }
    }
}
#[derive(Default)]
pub struct S029(pub Params);
impl Strategy for S029 {
    metadata!("S029", Paper, Take, Enforce, ETH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 300, ETH)?;
        let p = self.0;
        if !(p.start_s..=p.end_s).contains(&ctx.elapsed(id)?)
            || ctx.strike(&w)?.source != StrikeSource::Gamma
            || ctx.composite(id.asset)?.dispersion_bp_ppm > p.max_dispersion_bp_ppm
        {
            return None;
        }
        let fv = ctx.fv(&w, ctx.at_ms() / 1000, ctx.latest_spot(id.asset)?, true)?;
        best_take(ctx, &w, fv, p.min_edge_ppm)
    }
}
