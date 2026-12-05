//! Post two FV-discounted 15-minute bids and reprice at fixed checkpoints.
//! Missing FV suppresses posting. Rejected: crossing to complete a pair.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub interval_s: u64,
    pub cancel_s: u64,
    pub min_fv_move_ppm: u32,
    pub discount_ppm: u32,
    pub lock_margin_pips: u32,
    pub adverse_jump_ppb: u64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 60,
            interval_s: 30,
            cancel_s: 780,
            min_fv_move_ppm: 20_000,
            discount_ppm: 40_000,
            lock_margin_pips: 500,
            adverse_jump_ppb: 300_000,
        }
    }
}
#[derive(Default)]
pub struct S022(pub Params);
impl Strategy for S022 {
    metadata!("S022", QueueModeled, Maker, Enforce, BOTH, 900);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 900, BOTH)?;
        let p = self.0;
        let t = ctx.elapsed(id)?;
        if t >= p.cancel_s || t.checked_sub(p.start_s)?.checked_rem(p.interval_s)? != 0 {
            return None;
        }
        let fv = ctx.fv(&w, ctx.at_ms() / 1000, ctx.latest_spot(id.asset)?, false)?;
        let bid = |token, up| {
            let raw = probability(up, fv)
                .checked_sub(p.discount_ppm)?
                .checked_div(100)?;
            floor_tick(raw.min(ctx.book(token)?.1.best_bid()?), w.tick_pips)
                .filter(|&price| price > 0)
        };
        Some(Intent::MakerPair {
            up_pips: bid(w.up, true)?,
            down_pips: bid(w.down, false)?,
            policy: MakerPolicy {
                fv_up_ppm: fv,
                first_post_s: Some(p.start_s),
                cancel_fv_move_ppm: u32::MAX,
                adverse_jump_ppb: p.adverse_jump_ppb,
                cancel_margin_ppm: i64::MIN,
                max_age_ms: u64::MAX,
                end_s: p.cancel_s,
                single_leg_cutoff_s: p.cancel_s,
                max_posts: u32::MAX,
                requote_move_ppm: p.min_fv_move_ppm,
                lock_margin_pips: p.lock_margin_pips,
            },
        })
    }
}
