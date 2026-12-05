//! Execute M1 post-only bids and delayed cancellation. Queue evidence comes
//! from observed book changes. Rejected: treating price moves as fills.
mod confirmation;
mod lifecycle;
mod merge;

use self::confirmation::Confirmation;
use super::{Account, AccountVariant, Record, RecordKind};
use crate::{
    event::*,
    fee, fill,
    market::Ctx,
    strategy::{Intent, MakerPolicy},
};
use alloc::{collections::BTreeMap, vec::Vec};

#[derive(Default)]
pub(super) struct Maker {
    legs: BTreeMap<OutcomeId, Leg>,
    posts: u32,
    policy: Option<MakerPolicy>,
    outcome: MakerOutcome,
}

#[derive(Default)]
struct MakerOutcome {
    first_fill_at: Option<u64>,
    pair_completed: bool,
}

#[derive(Default)]
struct Leg {
    live: Option<Resting>,
    next: Option<Post>,
    next_confirmation: Option<Confirmation>,
    cancel_at: Option<u64>,
    cancel_processed: bool,
}

#[derive(Clone, Copy)]
struct Post {
    price: u32,
    shares: i64,
    live_at: u64,
    sent_at: u64,
    end_at: u64,
}

struct Resting {
    post: Post,
    ahead: i64,
    remaining: i64,
    confirmation: Confirmation,
}

impl Maker {
    pub(super) fn next_ms(&self) -> Option<u64> {
        self.legs
            .values()
            .flat_map(|leg| {
                [
                    leg.cancel_at.filter(|_| !leg.cancel_processed),
                    leg.next.filter(|_| leg.live.is_none()).map(|p| p.live_at),
                    leg.live.as_ref().and_then(|r| r.confirmation.next_ms()),
                ]
            })
            .flatten()
            .min()
    }
}

impl Account {
    pub(super) fn quote(
        &mut self,
        ctx: &Ctx,
        w: Window,
        intent: Intent,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let mut maker = self.makers.remove(&w.id).unwrap_or_default();
        let result = self.quote_inner(ctx, w, intent, &mut maker, out);
        self.makers.insert(w.id, maker);
        result
    }

    fn quote_inner(
        &mut self,
        ctx: &Ctx,
        w: Window,
        intent: Intent,
        maker: &mut Maker,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let now = ctx.at_ms();
        let effective = now.checked_add(self.latency_ms)?;
        let (quotes, policy) = match intent {
            Intent::CancelQuote { .. } => {
                for leg in maker.legs.values_mut() {
                    cancel(leg, effective);
                }
                return Some(());
            }
            Intent::Quote { token, price_pips } => (alloc::vec![(token, price_pips)], None),
            Intent::MakerSingle {
                token,
                price_pips,
                policy,
            } => (alloc::vec![(token, price_pips)], Some(policy)),
            Intent::MakerPair {
                up_pips,
                down_pips,
                policy,
            } => (
                alloc::vec![(w.up, up_pips), (w.down, down_pips)],
                Some(policy),
            ),
            _ => return None,
        };
        for &(token, _) in &quotes {
            if !complement_fresh(ctx, w.other(token)?) {
                return self.emit(
                    ctx,
                    out,
                    Some(w.id),
                    RecordKind::NoFill {
                        reason: "complement_stale",
                    },
                );
            }
        }
        if !self.orders_allowed(ctx, w, out)? {
            return Some(());
        }
        self.submit_quotes(ctx, w, intent, maker, &quotes, policy, effective, out)
    }

    #[allow(clippy::too_many_arguments)] // Keep the intent and quote policy explicit.
    fn submit_quotes(
        &mut self,
        ctx: &Ctx,
        w: Window,
        intent: Intent,
        maker: &mut Maker,
        quotes: &[(OutcomeId, u32)],
        policy: Option<MakerPolicy>,
        effective: u64,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let mut end_s = policy.map_or(u64::from(w.len_s), |p| p.end_s.min(u64::from(w.len_s)));
        if self.id.0 == "S019" {
            end_s = end_s.min(270);
        }
        let end_at = w.time_ms(end_s)?;
        if effective >= end_at {
            return Some(());
        }
        let now = ctx.at_ms();
        let first_post = policy.and_then(|p| p.first_post_s);
        if (maker.posts == 0 && first_post.is_some() && first_post != ctx.elapsed(w.id))
            || !self.may_post(w.id, maker, quotes, policy)
        {
            return Some(());
        }
        let prices: Vec<_> = quotes.iter().map(|&(_, p)| (p, 0)).collect();
        let sum = quotes
            .iter()
            .try_fold(0_u32, |s, &(_, p)| s.checked_add(p))?;
        if quotes.len() == 2 && sum > 10_000_u32.checked_sub(policy?.lock_margin_pips)? {
            return Some(());
        }
        let budget = if policy.is_some() {
            self.budget()?
        } else {
            self.throttle_size(10_000_000)?
        };
        let target = fill::whole_shares_at(budget, &prices)?;
        let order = quote_evidence(ctx, w, intent, quotes, target, sum)?;
        self.decision(ctx, w, intent, order, out)?;
        if target < w.min_size_micros.max(5_000_000) {
            return self.emit(ctx, out, Some(w.id), RecordKind::MinSize);
        }
        if !self.check_posts(ctx, w, quotes, out)? {
            return Some(());
        }
        for leg in maker.legs.values_mut() {
            cancel(leg, effective);
        }
        for &(token, price) in quotes {
            if self.id.0 == "S022"
                && policy.is_some_and(|p| {
                    lifecycle::quote_jump(ctx, w.id.asset).is_some_and(|j| {
                        j.unsigned_abs() >= p.adverse_jump_ppb && (j < 0) == (token == w.up)
                    })
                })
            {
                continue;
            }
            let leg = maker.legs.entry(token).or_default();
            leg.next = Some(Post {
                price,
                shares: target,
                live_at: effective,
                sent_at: now,
                end_at,
            });
            if leg.live.as_ref().is_none_or(|old| old.post.price != price) {
                let (_, own) = ctx.book(token)?;
                leg.next_confirmation = Some(Confirmation::new(fill::visible_bid_size(own, price)));
            }
        }
        maker.posts = maker.posts.saturating_add(1);
        maker.policy = policy;
        Some(())
    }

    fn may_post(
        &self,
        id: WindowId,
        maker: &Maker,
        quotes: &[(OutcomeId, u32)],
        policy: Option<MakerPolicy>,
    ) -> bool {
        if let Some(p) = policy {
            if maker.posts >= p.max_posts
                || maker.policy.is_some_and(|old| {
                    old.fv_up_ppm.abs_diff(p.fv_up_ppm) < p.requote_move_ppm
                        && p.max_posts == u32::MAX
                })
                || (quotes.len() == 1
                    && (maker.legs.values().any(active) || self.positions.contains_key(&id)))
            {
                return false;
            }
        }
        if policy.is_none()
            && quotes.first().is_some_and(|&(token, price)| {
                maker
                    .legs
                    .iter()
                    .all(|(&t, leg)| t == token || !active(leg))
                    && maker.legs.get(&token).is_some_and(|leg| {
                        leg.next
                            .or_else(|| {
                                leg.live
                                    .as_ref()
                                    .filter(|_| leg.cancel_at.is_none())
                                    .map(|x| x.post)
                            })
                            .is_some_and(|post| post.price == price)
                    })
            })
        {
            return false;
        }
        true
    }

    fn check_posts(
        &mut self,
        ctx: &Ctx,
        w: Window,
        quotes: &[(OutcomeId, u32)],
        out: &mut Vec<Record>,
    ) -> Option<bool> {
        let mut accepted = true;
        for &(token, price) in quotes {
            if crossing(ctx, w, token, price)
                || !(1..10_000).contains(&price)
                || price.checked_rem(w.tick_pips)? != 0
            {
                self.emit(
                    ctx,
                    out,
                    Some(w.id),
                    RecordKind::PostOnlyReject {
                        token,
                        price_pips: price,
                    },
                )?;
                accepted = false;
            }
        }
        Some(accepted)
    }

    pub(super) fn advance_makers(
        &mut self,
        ctx: &Ctx,
        event: &Event,
        input_tick: bool,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let ids: Vec<_> = self.makers.keys().copied().collect();
        for id in ids {
            let w = *ctx.window(id)?;
            let mut maker = self.makers.remove(&id)?;
            self.enforce_single_leg_cutoff(ctx, w, &mut maker)?;
            if input_tick {
                self.maker_cancellations(ctx, w, &mut maker)?;
            }
            for (&token, leg) in &mut maker.legs {
                self.advance_leg(ctx, w, token, leg, event, &mut maker.outcome, out)?;
            }
            self.makers.insert(id, maker);
        }
        Some(())
    }

    pub(super) fn clear_maker(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if let Some(maker) = self.makers.remove(&id) {
            for (token, leg) in maker.legs {
                if active(&leg) {
                    self.emit(
                        ctx,
                        out,
                        Some(id),
                        RecordKind::QuoteCancel {
                            token,
                            reason: "coverage_or_resolution",
                        },
                    )?;
                }
            }
        }
        Some(())
    }
}

fn quote_evidence(
    ctx: &Ctx,
    w: Window,
    intent: Intent,
    quotes: &[(OutcomeId, u32)],
    target: i64,
    sum: u32,
) -> Option<super::OrderEvidence> {
    let &(token, price) = quotes.first()?;
    let mid = ctx.mid(token);
    let mut evidence = super::OrderEvidence {
        token: Some(token),
        pm_ppm: mid,
        order_limit_pips: Some(price),
        shares_target_micros: Some(target),
        ..Default::default()
    };
    match intent {
        Intent::MakerPair { .. } => {
            evidence.gate_margin_ppm =
                Some(i64::from(10_000_u32.checked_sub(sum)?).checked_mul(100)?);
        }
        Intent::MakerSingle { policy, .. } => {
            let fair = if token == w.up {
                policy.fv_up_ppm
            } else {
                1_000_000_u32.checked_sub(policy.fv_up_ppm)?
            };
            let paid = price.checked_mul(100)?;
            evidence.e_mid_ppm = mid.and_then(|pm| fee::mid_edge(fair, pm, 0, paid));
            evidence.e_paid_ppm = fee::paid_edge(fair, 0, paid);
            evidence.gate_margin_ppm = evidence.e_mid_ppm;
        }
        _ => {}
    }
    Some(evidence)
}

fn active(leg: &Leg) -> bool {
    leg.live.is_some() || leg.next.is_some()
}

fn cancel(leg: &mut Leg, effective: u64) {
    leg.next = None;
    leg.next_confirmation = None;
    if let Some(resting) = &leg.live {
        let effective = effective.max(resting.post.live_at.saturating_add(1000));
        leg.cancel_at = Some(
            leg.cancel_at
                .map_or(effective, |prior| prior.min(effective)),
        );
    }
}

fn crossing(ctx: &Ctx, w: Window, token: OutcomeId, price: u32) -> bool {
    ctx.book(token)
        .and_then(|(_, b)| b.best_ask())
        .is_none_or(|ask| price >= ask)
        || w.other(token)
            .and_then(|other| ctx.book(other))
            .and_then(|(_, b)| b.best_bid())
            .is_some_and(|bid| price.saturating_add(bid) >= 10_000)
}

fn complement_fresh(ctx: &Ctx, token: OutcomeId) -> bool {
    // All registered cards bind the three-second book age. REST verification
    // alone does not renew the receipt time used for M1 queue initialization.
    ctx.book_fresh(token)
        && ctx
            .book(token)
            .is_some_and(|(at, _)| ctx.at_ms().saturating_sub(*at) <= 3000)
}
