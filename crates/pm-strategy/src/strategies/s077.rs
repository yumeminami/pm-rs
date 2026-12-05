//! Evaluate each 15-minute checkpoint at its first healthy second. Missing
//! inputs leave the checkpoint open briefly. Rejected: retrying a weak signal.
use super::*;
use alloc::collections::BTreeSet;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub checkpoints_s: [u64; 2],
    pub grace_s: u64,
    pub min_edge_ppm: i64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            checkpoints_s: [300, 600],
            grace_s: 5,
            min_edge_ppm: 100_000,
        }
    }
}
#[derive(Default)]
pub struct S077 {
    pub params: Params,
    seen: BTreeSet<(WindowId, u64)>,
}
impl S077 {
    pub fn new(params: Params) -> Self {
        Self {
            params,
            ..Self::default()
        }
    }
}
impl Strategy for S077 {
    metadata!("S077", Paper, Take, Enforce, BOTH, 900);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        self.seen.retain(|(w, _)| ctx.window(*w).is_some());
        let w = healthy(ctx, id, 900, BOTH)?;
        let t = ctx.elapsed(id)?;
        let checkpoint = self
            .params
            .checkpoints_s
            .into_iter()
            .find(|&c| (c..=c.saturating_add(self.params.grace_s)).contains(&t))?;
        let fv = ctx.fv(&w, ctx.at_ms() / 1000, ctx.latest_spot(id.asset)?, false)?;
        if !self.seen.insert((id, checkpoint)) {
            return None;
        }
        best_take(ctx, &w, fv, self.params.min_edge_ppm)
    }
}
