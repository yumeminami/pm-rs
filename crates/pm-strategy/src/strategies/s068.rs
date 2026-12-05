//! Fade extreme token flow with a frozen asset threshold. An unset threshold
//! suppresses entry. Rejected: learning q90 from the evaluation sample.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub min_edge_ppm: i64,
    pub btc_q90_usd_micros: Option<u64>,
    pub eth_q90_usd_micros: Option<u64>,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 60,
            end_s: 270,
            min_edge_ppm: 100_000,
            btc_q90_usd_micros: None,
            eth_q90_usd_micros: None,
        }
    }
}
#[derive(Default)]
pub struct S068(pub Params);
impl Strategy for S068 {
    metadata!("S068", Paper, Take, Enforce, BOTH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let p = self.0;
        let q90 = match id.asset {
            Asset::Btc => p.btc_q90_usd_micros,
            Asset::Eth => p.eth_q90_usd_micros,
        }?;
        let w = healthy(ctx, id, 300, BOTH)?;
        let ofi = ctx.ofi_30(&w)?;
        if !(p.start_s..=p.end_s).contains(&ctx.elapsed(id)?)
            || ofi == 0
            || ofi.unsigned_abs() < q90
        {
            return None;
        }
        let fv = ctx.fv(&w, ctx.at_ms() / 1000, ctx.latest_spot(id.asset)?, false)?;
        let up = ofi > 0;
        (edge(ctx, &w, up, fv)? <= p.min_edge_ppm.checked_neg()?
            && edge(ctx, &w, !up, fv)? >= p.min_edge_ppm)
            .then_some(take(&w, !up, fv))
    }
}
