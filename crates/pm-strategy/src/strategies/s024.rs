//! Post an early ETH complete set at a locked discount. The account holds
//! unmatched fills after the cutoff. Rejected: buying the missing leg aggressively.
use super::*;
use alloc::collections::BTreeSet;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub start_s: u64,
    pub end_s: u64,
    pub cancel_s: u64,
    pub single_leg_cutoff_s: u64,
    pub lock_margin_pips: u32,
    pub min_follower_pips: u32,
    pub adverse_jump_ppb: u64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            start_s: 5,
            end_s: 15,
            cancel_s: 270,
            single_leg_cutoff_s: 240,
            lock_margin_pips: 500,
            min_follower_pips: 500,
            adverse_jump_ppb: 300_000,
        }
    }
}
#[derive(Default)]
pub struct S024 {
    pub params: Params,
    seen: BTreeSet<WindowId>,
}
impl S024 {
    pub fn new(params: Params) -> Self {
        Self {
            params,
            ..Self::default()
        }
    }
}
impl Strategy for S024 {
    metadata!("S024", QueueModeled, Maker, Enforce, ETH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = healthy(ctx, id, 300, ETH)?;
        let p = self.params;
        if !(p.start_s..=p.end_s).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let fv = ctx.fv(&w, ctx.at_ms() / 1000, ctx.latest_spot(id.asset)?, false)?;
        self.seen.retain(|id| ctx.window(*id).is_some());
        if !self.seen.insert(id) {
            return None;
        }
        let up = fv >= 500_000;
        let (leader, follower) = if up { (w.up, w.down) } else { (w.down, w.up) };
        let lead = ctx.book(leader)?.1.best_bid()?;
        let follow = floor_tick(
            ctx.book(follower)?.1.best_bid()?.min(
                10_000_u32
                    .checked_sub(p.lock_margin_pips)?
                    .checked_sub(lead)?,
            ),
            w.tick_pips,
        )?;
        if follow < p.min_follower_pips {
            return None;
        }
        let (up_pips, down_pips) = if up { (lead, follow) } else { (follow, lead) };
        Some(Intent::MakerPair {
            up_pips,
            down_pips,
            policy: MakerPolicy {
                fv_up_ppm: fv,
                first_post_s: None,
                cancel_fv_move_ppm: u32::MAX,
                adverse_jump_ppb: p.adverse_jump_ppb,
                cancel_margin_ppm: i64::MIN,
                max_age_ms: u64::MAX,
                end_s: p.cancel_s,
                single_leg_cutoff_s: p.single_leg_cutoff_s,
                max_posts: 1,
                requote_move_ppm: u32::MAX,
                lock_margin_pips: p.lock_margin_pips,
            },
        })
    }
}
