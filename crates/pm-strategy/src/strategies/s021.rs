//! Join ETH best bids using midpoint-shrunk FV. The account tracks reposts
//! and cancel latency. Rejected: improving the displayed bid.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub min_margin_ppm: i64,
    pub cancel_fv_drop_ppm: u32,
    pub adverse_jump_ppb: u64,
    pub cancel_margin_ppm: i64,
    pub max_age_ms: u64,
    pub max_posts: u32,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 30,
            end_s: 240,
            min_margin_ppm: 50_000,
            cancel_fv_drop_ppm: 40_000,
            adverse_jump_ppb: 300_000,
            cancel_margin_ppm: 20_000,
            max_age_ms: 20_000,
            max_posts: 2,
        }
    }
}
#[derive(Default)]
pub struct S021(pub Params);
impl Strategy for S021 {
    metadata!("S021", QueueModeled, Maker, Enforce, ETH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 300, ETH)?;
        let p = self.0;
        if !(p.start_s..=p.end_s).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let fv = ctx.fv(&w, ctx.at_ms() / 1000, ctx.latest_spot(id.asset)?, false)?;
        let (up, _) = best_value(ctx, &w, fv)?;
        let token = if up { w.up } else { w.down };
        let price = ctx.book(token)?.1.best_bid()?;
        let margin = (i64::from(probability(up, fv)).checked_add(i64::from(ctx.mid(token)?))? / 2)
            .checked_sub(i64::from(price).checked_mul(100)?)?;
        (margin >= p.min_margin_ppm).then_some(Intent::MakerSingle {
            token,
            price_pips: price,
            policy: MakerPolicy {
                fv_up_ppm: fv,
                first_post_s: None,
                cancel_fv_move_ppm: p.cancel_fv_drop_ppm,
                adverse_jump_ppb: p.adverse_jump_ppb,
                cancel_margin_ppm: p.cancel_margin_ppm,
                max_age_ms: p.max_age_ms,
                end_s: p.end_s.saturating_add(1),
                single_leg_cutoff_s: p.end_s.saturating_add(1),
                max_posts: p.max_posts,
                requote_move_ppm: u32::MAX,
                lock_margin_pips: 0,
            },
        })
    }
}
