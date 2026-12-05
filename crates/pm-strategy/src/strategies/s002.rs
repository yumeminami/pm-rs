//! Signal the BTC complete-set control on qualifying pair prices. Missing
//! quotes suppress a signal. The account audits stale legs. Rejected: legging.
use super::*;
use crate::{fee::GATE_PPM, fill::lock_edge};

pub struct S002;
impl Strategy for S002 {
    metadata!("S002", Control, Lock, ReportOnly, &[Asset::Btc]);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        if id.asset != Asset::Btc || !(15..=270).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let w = ctx.window(id)?;
        let up = ctx.book(w.up)?.1.best_ask()?;
        let down = ctx.book(w.down)?.1.best_ask()?;
        (lock_edge(up, down, w.fee_rate_ppm)? >= GATE_PPM).then_some(Intent::Lock {
            up: w.up,
            down: w.down,
        })
    }
}
