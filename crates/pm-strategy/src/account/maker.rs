//! Maintain delayed quote transitions and one print-driven queue per window.
//! Exposure caps are enforced again at fill time. Gaps cancel immediately.
//! Rejected: passive fills from quote movement or complementary prints.
use super::{Account, Record, RecordKind};
use crate::{
    event::*,
    fee,
    fill::{self, MakerQueue},
    market::Ctx,
    strategy::Intent,
};
use alloc::{collections::VecDeque, vec::Vec};

type Desired = Option<(TokenId, u32)>;

#[derive(Default)]
pub(super) struct Maker {
    desired: Desired,
    queue: Option<Resting>,
    changes: VecDeque<Change>,
}

struct Change {
    at_ms: u64,
    next: Option<Resting>,
}

struct Resting {
    queue: MakerQueue,
    q_own_only: bool,
    budget_micros: i64,
}

impl Account {
    pub(super) fn quote(
        &mut self,
        ctx: &Ctx,
        w: Window,
        intent: Intent,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let desired = match intent {
            Intent::Quote { token, price_pips }
                if w.other(token).is_some()
                    && (1000..=9000).contains(&price_pips)
                    && ctx.at_ms() < w.time_ms(270)? =>
            {
                Some((token, price_pips))
            }
            Intent::Quote { .. } | Intent::CancelQuote { .. } => None,
            _ => return None,
        };
        if self.makers.get(&w.id).and_then(|m| m.desired) == desired {
            return Some(());
        }
        let apply_at = ctx.at_ms().checked_add(self.latency_ms)?;
        let next = if let Some((token, price)) = desired {
            let Some(next) = self.build_quote(ctx, w, token, price, apply_at)? else {
                return Some(());
            };
            Some(next)
        } else {
            None
        };
        let maker = self.makers.entry(w.id).or_default();
        if maker.changes.back().is_some_and(|c| c.at_ms == apply_at) {
            maker.changes.pop_back();
        }
        if maker.changes.len() >= 4096 {
            return None;
        }
        maker.desired = desired;
        maker.changes.push_back(Change {
            at_ms: apply_at,
            next,
        });
        self.emit(ctx, out, Some(w.id), RecordKind::Decision { intent })
    }

    fn build_quote(
        &self,
        ctx: &Ctx,
        w: Window,
        token: TokenId,
        price: u32,
        at_ms: u64,
    ) -> Option<Option<Resting>> {
        let Some((_, own)) = ctx.book(token) else {
            return Some(None);
        };
        let complement = ctx
            .book(w.other(token)?)
            .filter(|(at, _)| ctx.at_ms().saturating_sub(*at) <= 7000);
        let ahead = fill::queue_ahead(own, complement.map(|(_, book)| book), price)?;
        let budget_micros = self.throttle_size(10_000_000)?;
        let size = self.maker_size(w.id, token, price, i64::MAX, budget_micros)?;
        if size < w.min_size_micros.max(5_000_000) {
            return Some(None);
        }
        Some(Some(Resting {
            queue: MakerQueue {
                token,
                price_pips: price,
                ahead_micros: ahead,
                remaining_micros: size,
                visible_ms: at_ms,
                cancel_ms: None,
                expiry_ms: w.time_ms(275)?,
            },
            q_own_only: complement.is_none(),
            budget_micros,
        }))
    }

    fn maker_size(
        &self,
        id: WindowId,
        token: TokenId,
        price: u32,
        limit: i64,
        order_cap: i64,
    ) -> Option<i64> {
        let (token_cost, other_cost, shares, other_shares) =
            self.positions.get(&id).map_or((0, 0, 0, 0), |p| {
                if token == p.up {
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
        let cash = self
            .cash
            .min(order_cap)
            .min(30_000_000_i64.checked_sub(token_cost)?)
            .min(
                50_000_000_i64
                    .checked_sub(token_cost)?
                    .checked_sub(other_cost)?,
            )
            .max(0);
        let shares = limit.min(
            40_000_000_i64
                .checked_add(other_shares)?
                .checked_sub(shares)?
                .max(0),
        );
        fill::max_affordable(shares, cash, |n| fee::cost(n, price))
    }

    pub(super) fn advance_makers(
        &mut self,
        ctx: &Ctx,
        event: &Event,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let ids: Vec<_> = self.makers.keys().copied().collect();
        for id in ids {
            let w = *ctx.window(id)?;
            if ctx.at_ms() >= w.time_ms(275)? {
                self.clear_maker(ctx, id, out)?;
                continue;
            }
            let mut maker = self.makers.remove(&id)?;
            self.advance_quote(ctx, id, &mut maker, out)?;
            if let (Event::Print(print), Some(queue)) = (event, &mut maker.queue) {
                self.maker_print(ctx, w, queue, *print, out)?;
            }
            self.makers.insert(id, maker);
        }
        Some(())
    }

    fn advance_quote(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        maker: &mut Maker,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        while maker
            .changes
            .front()
            .is_some_and(|change| change.at_ms <= ctx.at_ms())
        {
            let change = maker.changes.pop_front()?;
            if let Some(old) = maker.queue.take() {
                self.emit(
                    ctx,
                    out,
                    Some(id),
                    RecordKind::QuoteCancel {
                        token: old.queue.token,
                        reason: "replace_or_cancel",
                    },
                )?;
            }
            if let Some(resting) = change.next {
                let queue = resting.queue;
                self.emit(
                    ctx,
                    out,
                    Some(id),
                    RecordKind::QuoteVisible {
                        token: queue.token,
                        price_pips: queue.price_pips,
                        shares_micros: queue.remaining_micros,
                        ahead_micros: queue.ahead_micros,
                        q_own_only: resting.q_own_only,
                    },
                )?;
                maker.queue = Some(resting);
            }
        }
        Some(())
    }

    fn maker_print(
        &mut self,
        ctx: &Ctx,
        w: Window,
        resting: &mut Resting,
        print: Print,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let queue = &mut resting.queue;
        let available = queue.print(print)?;
        if available == 0 {
            return Some(());
        }
        let size = self.maker_size(
            w.id,
            queue.token,
            queue.price_pips,
            available,
            resting.budget_micros,
        )?;
        queue.remaining_micros = queue
            .remaining_micros
            .checked_add(available.checked_sub(size)?)?;
        if size == 0 {
            return Some(());
        }
        let level = fill::make_fill(queue.token, queue.price_pips, size, 0, None, true)?;
        resting.budget_micros = resting.budget_micros.checked_sub(level.cost_micros)?;
        self.emit(
            ctx,
            out,
            Some(w.id),
            RecordKind::Fill {
                up: w.up,
                down: w.down,
                lock: false,
                maker: true,
                levels: alloc::vec![level],
            },
        )
    }

    pub(super) fn clear_maker(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if let Some(queue) = self.makers.remove(&id).and_then(|maker| maker.queue) {
            self.emit(
                ctx,
                out,
                Some(id),
                RecordKind::QuoteCancel {
                    token: queue.queue.token,
                    reason: "coverage_or_expiry",
                },
            )?;
        }
        Some(())
    }
}
