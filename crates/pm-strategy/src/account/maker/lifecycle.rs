//! Advance quote visibility, fills and cancellation in receipt time. Pending
//! confirmations preserve prints across delayed cancellation. Rejected:
//! rewriting queue history when a quote is replaced.
use super::*;
use crate::fixed::ln_ratio;

impl Account {
    pub(super) fn enforce_single_leg_cutoff(
        &self,
        ctx: &Ctx,
        w: Window,
        maker: &mut Maker,
    ) -> Option<()> {
        let Some(policy) = maker.policy else {
            return Some(());
        };
        if policy.single_leg_cutoff_s >= u64::from(w.len_s)
            || self
                .positions
                .get(&w.id)
                .is_none_or(|p| p.up_shares == p.down_shares)
        {
            return Some(());
        }
        let cutoff = w.time_ms(policy.single_leg_cutoff_s)?;
        if ctx.at_ms() >= cutoff {
            for leg in maker.legs.values_mut() {
                leg.next = None;
                leg.next_confirmation = None;
                if let Some(live) = &mut leg.live {
                    live.post.end_at = live.post.end_at.min(cutoff);
                }
            }
        }
        Some(())
    }

    pub(super) fn maker_cancellations(
        &self,
        ctx: &Ctx,
        w: Window,
        maker: &mut Maker,
    ) -> Option<()> {
        let now = ctx.at_ms();
        let effective = now.checked_add(self.latency_ms)?;
        if ctx.feed_gap(&w)
            || ctx.spot_paused(w.id.asset)
            || ctx.clock_paused()
            || self.registered.is_none()
            || ctx.fee_schedule(w.id).is_none()
        {
            for leg in maker.legs.values_mut() {
                cancel(leg, effective);
            }
            return Some(());
        }
        let Some(policy) = maker.policy else {
            if now >= w.time_ms(275)? {
                for leg in maker.legs.values_mut() {
                    cancel(leg, now);
                }
            }
            return Some(());
        };
        let sec = now / 1000;
        let elapsed = sec.saturating_sub(w.id.t0_s);
        let jump = quote_jump(ctx, w.id.asset);
        let fv = ctx
            .latest_spot(w.id.asset)
            .and_then(|s| ctx.fv(&w, sec, s, false));
        for (&token, leg) in &mut maker.legs {
            let post = leg.live.as_ref().map(|r| r.post).or(leg.next);
            let Some(post) = post else {
                continue;
            };
            let against = jump.is_some_and(|j| {
                j.unsigned_abs() >= policy.adverse_jump_ppb
                    && (self.id.0 == "S024" || (j < 0) == (token == w.up))
            });
            let faded = fv
                .and_then(|value| {
                    let side = |p: u32| {
                        if token == w.up {
                            p
                        } else {
                            1_000_000_u32.saturating_sub(p)
                        }
                    };
                    let loss = side(policy.fv_up_ppm).saturating_sub(side(value));
                    let margin =
                        ((i64::from(side(value)).checked_add(i64::from(ctx.mid(token)?))?) / 2)
                            .checked_sub(i64::from(post.price).checked_mul(100)?)?;
                    Some(loss >= policy.cancel_fv_move_ppm || margin < policy.cancel_margin_ppm)
                })
                .unwrap_or(false);
            if elapsed >= policy.end_s
                || against
                || faded
                || now.saturating_sub(post.live_at) > policy.max_age_ms
            {
                cancel(leg, effective);
            }
        }
        Some(())
    }

    #[allow(clippy::too_many_arguments)] // Explicit leg and window identify each journal fact.
    pub(super) fn advance_leg(
        &mut self,
        ctx: &Ctx,
        w: Window,
        token: OutcomeId,
        leg: &mut Leg,
        event: &Event,
        outcome: &mut MakerOutcome,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let now = ctx.at_ms();
        if let (
            Some(post),
            Some(pending),
            Event::Book {
                token: changed,
                book,
                fresh: true,
                ..
            },
        ) = (leg.next, &mut leg.next_confirmation, event)
        {
            if *changed == token {
                pending.book(now, fill::visible_bid_size(book, post.price));
            }
        }
        if leg.live.is_none() && leg.next.is_some_and(|p| now >= p.live_at) {
            self.make_visible(ctx, w, token, leg, out)?;
        }
        if let Some(r) = &mut leg.live {
            let end = leg
                .cancel_at
                .map_or(r.post.end_at, |at| at.min(r.post.end_at));
            if let Event::Book {
                token: changed,
                book,
                fresh: true,
                ..
            } = event
            {
                if *changed == token && now < end {
                    r.confirmation
                        .book(now, fill::visible_bid_size(book, r.post.price));
                }
            }
            if let Event::Print(print) = *event {
                if now >= r.post.live_at && now < end {
                    r.confirmation
                        .print(print, token, w.other(token)?, r.post.price);
                }
            }
            self.resolve_prints(ctx, w, token, r, end, outcome, out)?;
            let dust = r.remaining < 5_000_000;
            if dust || (now >= end && !r.confirmation.pending()) {
                if leg.next.is_some_and(|post| post.price == r.post.price) {
                    if let Some(mut old) = leg.live.take() {
                        old.confirmation.discard_pending();
                        leg.next_confirmation = Some(old.confirmation);
                    }
                } else {
                    leg.live = None;
                }
                leg.cancel_at = None;
                leg.cancel_processed = false;
                self.emit(
                    ctx,
                    out,
                    Some(w.id),
                    RecordKind::QuoteCancel {
                        token,
                        reason: if dust { "dust" } else { "replace_or_cancel" },
                    },
                )?;
            } else if now >= end {
                // Retain the eligibility bound while a pre-cancel print expires.
                leg.cancel_processed = true;
            }
        }
        if leg.live.is_none() && leg.next.is_some_and(|p| now >= p.live_at) {
            self.make_visible(ctx, w, token, leg, out)?;
        }
        Some(())
    }

    fn make_visible(
        &mut self,
        ctx: &Ctx,
        w: Window,
        token: OutcomeId,
        leg: &mut Leg,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let mut post = leg.next.take()?;
        let confirmation = leg.next_confirmation.take();
        if ctx.at_ms() >= post.end_at {
            return Some(());
        }
        let other = w.other(token)?;
        if !complement_fresh(ctx, other) {
            return self.emit(
                ctx,
                out,
                Some(w.id),
                RecordKind::NoFill {
                    reason: "complement_stale",
                },
            );
        }
        if !self.orders_allowed(ctx, w, out)?
            || !self.check_posts(ctx, w, &[(token, post.price)], out)?
        {
            return Some(());
        }
        let (_, own) = ctx.book(token)?;
        let (_, complement) = ctx.book(other)?;
        let Some(mut ahead) = fill::queue_ahead(own, Some(complement), post.price) else {
            return self.emit(
                ctx,
                out,
                Some(w.id),
                RecordKind::NoFill {
                    reason: "queue_unknown",
                },
            );
        };
        if self.variant == AccountVariant::MakerS2Queue150 {
            ahead = i64::try_from((i128::from(ahead).checked_mul(3)?.checked_add(1)?) / 2).ok()?;
        }
        self.emit(
            ctx,
            out,
            Some(w.id),
            RecordKind::QuoteVisible {
                token,
                price_pips: post.price,
                shares_micros: post.shares,
                ahead_micros: ahead,
                q_own_only: false,
            },
        )?;
        post.live_at = ctx.at_ms();
        leg.live = Some(Resting {
            post,
            ahead,
            remaining: post.shares,
            confirmation: confirmation
                .unwrap_or_else(|| Confirmation::new(fill::visible_bid_size(own, post.price))),
        });
        Some(())
    }

    #[allow(clippy::too_many_arguments)] // Keep queue state and per-window timing explicit.
    fn resolve_prints(
        &mut self,
        ctx: &Ctx,
        w: Window,
        token: OutcomeId,
        resting: &mut Resting,
        end: u64,
        outcome: &mut MakerOutcome,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let optimistic = self.variant == AccountVariant::MakerS1Optimistic;
        let mut unconfirmed = 0;
        while let Some((print, through)) =
            resting
                .confirmation
                .resolve(ctx.at_ms(), end, optimistic, &mut unconfirmed)
        {
            let volume = if through {
                resting.remaining
            } else {
                let used = resting.ahead.min(print.size_micros);
                resting.ahead = resting.ahead.checked_sub(used)?;
                print.size_micros.checked_sub(used)?.min(resting.remaining)
            };
            self.emit(
                ctx,
                out,
                Some(w.id),
                RecordKind::QueueAdvance {
                    token,
                    ahead_micros: resting.ahead,
                    print_at_ms: print.at_ms,
                },
            )?;
            if volume == 0 {
                continue;
            }
            let size = self.affordable_maker(w, token, resting.post.price, volume)?;
            if size == 0 {
                continue;
            }
            resting.remaining = resting.remaining.checked_sub(size)?;
            let level = fill::make_fill(token, resting.post.price, size, 0, None, true)?;
            let is_first = outcome.first_fill_at.is_none();
            let first = *outcome.first_fill_at.get_or_insert(print.at_ms);
            self.emit(
                ctx,
                out,
                Some(w.id),
                Self::fill_record(
                    w,
                    false,
                    true,
                    alloc::vec![level],
                    resting.post.sent_at,
                    print.at_ms,
                )?,
            )?;
            if is_first {
                self.emit(
                    ctx,
                    out,
                    Some(w.id),
                    RecordKind::MakerFirstFill {
                        delay_ms: first.saturating_sub(resting.post.sent_at),
                    },
                )?;
            }
            if matches!(self.id.0, "S024" | "S022") {
                let merged = self.merge_pair(ctx, w.id, out)?;
                if merged && !outcome.pair_completed {
                    outcome.pair_completed = true;
                    self.emit(
                        ctx,
                        out,
                        Some(w.id),
                        RecordKind::PairComplete {
                            first_fill_at_ms: first,
                            delay_ms: print.at_ms.saturating_sub(first),
                        },
                    )?;
                }
            }
            if resting.remaining < 5_000_000 {
                break;
            }
        }
        if unconfirmed > 0 {
            self.emit(
                ctx,
                out,
                Some(w.id),
                RecordKind::MakerPrintUnconfirmed { count: unconfirmed },
            )?;
        }
        Some(())
    }

    fn affordable_maker(
        &self,
        w: Window,
        token: OutcomeId,
        price: u32,
        volume: i64,
    ) -> Option<i64> {
        let (cost_cap, limit) = if self.id.0 == "S019" {
            let (own, other, own_qty, other_qty) =
                self.positions.get(&w.id).map_or((0, 0, 0, 0), |p| {
                    if token == w.up {
                        (
                            p.up_cost_micros,
                            p.down_cost_micros,
                            p.up_shares,
                            p.down_shares,
                        )
                    } else {
                        (
                            p.down_cost_micros,
                            p.up_cost_micros,
                            p.down_shares,
                            p.up_shares,
                        )
                    }
                });
            (
                30_000_000_i64
                    .saturating_sub(own)
                    .min(50_000_000_i64.saturating_sub(own).saturating_sub(other)),
                volume.min(
                    40_000_000_i64
                        .saturating_add(other_qty)
                        .saturating_sub(own_qty),
                ),
            )
        } else {
            (self.cash, volume)
        };
        fill::max_affordable(limit.max(0), cost_cap.min(self.cash).max(0), |n| {
            fee::cost(n, price)
        })
    }
}

pub(super) fn quote_jump(ctx: &Ctx, asset: Asset) -> Option<i64> {
    let now = ctx.at_ms() / 1000;
    ln_ratio(
        ctx.spot_at(asset, now)?,
        ctx.spot_at(asset, now.checked_sub(3)?)?,
    )
}
