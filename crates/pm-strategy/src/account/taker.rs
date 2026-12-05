//! Schedule taker observations and commit executable plans. Both pair legs
//! are priced and cash-checked before either is booked. Missing books expire.
//! Rejected: retrying against a better second execution snapshot.
use super::{Account, Record, RecordKind};
use crate::{
    book::{Book, ShadowDepth},
    event::*,
    fee,
    fill::{self, GateFailure, TakeRules, Walk},
    market::Ctx,
    strategy::*,
};
use alloc::vec::Vec;

pub(super) struct Leg {
    token: TokenId,
    cap: u32,
    snapshot: Option<Book>,
}

pub(super) struct Pending {
    first: Leg,
    second: Option<Leg>,
    ready: u64,
    deadline: u64,
    target_shares: i64,
    model: Option<u32>,
    gate: GateMode,
}

impl Account {
    pub(super) fn expire_pending(&mut self, ctx: &Ctx, out: &mut Vec<Record>) -> Option<()> {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| ctx.at_ms() > p.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.pending.remove(&id);
            self.emit(
                ctx,
                out,
                Some(id),
                RecordKind::NoFill {
                    reason: "no_snapshot",
                },
            )?;
        }
        Some(())
    }

    pub(super) fn enter_taker(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        spec: &StrategySpec,
        intent: Intent,
        decided_ms: u64,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if self.positions.contains_key(&id) || self.pending.contains_key(&id) {
            return Some(());
        }
        let Some(w) = ctx.window(id) else {
            return Some(());
        };
        let (token, pair, model) = match intent {
            Intent::Take { token, p_model_ppm } if w.other(token).is_some() => {
                (token, None, p_model_ppm)
            }
            Intent::Lock { up, down } if up == w.up && down == w.down => (up, Some(down), None),
            _ => return None,
        };
        self.emit(ctx, out, Some(id), RecordKind::Decision { intent })?;
        if self.id.0 == "S035" {
            return self.emit(
                ctx,
                out,
                Some(id),
                negative_control(model?, w.fee_rate_ppm)?,
            );
        }
        if pair.is_some_and(|other| !fresh_pair(ctx, token, other)) {
            return self.emit(ctx, out, Some(id), RecordKind::StaleLeg);
        }
        let Some(ask) = best_ask(ctx, token) else {
            return self.emit(
                ctx,
                out,
                Some(id),
                RecordKind::NoFill {
                    reason: "no_decision_book",
                },
            );
        };
        let mut cap = ask.checked_add(200)?;
        if self.id.0 == "S034" {
            cap = cap.min(300);
        }
        let first = Leg {
            token,
            cap,
            snapshot: None,
        };
        let (second, target_shares) = if let Some(other) = pair {
            let Some(other_ask) = best_ask(ctx, other) else {
                return self.emit(
                    ctx,
                    out,
                    Some(id),
                    RecordKind::NoFill {
                        reason: "no_decision_book",
                    },
                );
            };
            let qty = fill::whole_shares_at(
                self.budget()?,
                &[(ask, w.fee_rate_ppm), (other_ask, w.fee_rate_ppm)],
            )?;
            (
                Some(Leg {
                    token: other,
                    cap: other_ask.checked_add(200)?,
                    snapshot: None,
                }),
                qty,
            )
        } else {
            (
                None,
                fill::whole_shares(self.budget()?, ask, w.fee_rate_ppm)?,
            )
        };
        let ready = decided_ms.max(ctx.at_ms()).checked_add(self.latency_ms)?;
        let deadline = decided_ms.max(ctx.at_ms()).checked_add(12_000)?;
        self.pending.insert(
            id,
            Pending {
                first,
                second,
                ready,
                deadline,
                target_shares,
                model,
                gate: spec.gate,
            },
        );
        Some(())
    }

    pub(super) fn snapshot(
        &mut self,
        ctx: &Ctx,
        token: TokenId,
        book: &Book,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let w = *ctx.for_token(token)?;
        let Some(pending) = self.pending.get_mut(&w.id) else {
            return Some(());
        };
        if ctx.at_ms() < pending.ready {
            return Some(());
        }
        for leg in core::iter::once(&mut pending.first).chain(pending.second.iter_mut()) {
            if leg.token == token && leg.snapshot.is_none() {
                leg.snapshot = Some(book.clone());
            }
        }
        if pending.first.snapshot.is_none()
            || pending
                .second
                .as_ref()
                .is_some_and(|leg| leg.snapshot.is_none())
        {
            return Some(());
        }
        let p = self.pending.remove(&w.id)?;
        self.execute(ctx, w, &p, out)
    }

    fn execute(&mut self, ctx: &Ctx, w: Window, p: &Pending, out: &mut Vec<Record>) -> Option<()> {
        let (mut result, lock) = if let Some(second) = &p.second {
            (self.lock_walk(w, p, second)?, true)
        } else {
            (
                self.walk_leg(w, p, &p.first, p.target_shares, self.cash)?,
                false,
            )
        };
        if result.shares()? == 0 {
            if let Some(failure) = result.rejected {
                return self.emit(ctx, out, Some(w.id), RecordKind::GateReject(failure));
            }
        }
        let minimum = w.min_size_micros.max(5_000_000);
        let leg_shares = result.shares()?.checked_div(if lock { 2 } else { 1 })?;
        if leg_shares < minimum {
            return self.emit(ctx, out, Some(w.id), RecordKind::MinSize);
        }
        let levels = core::mem::take(&mut result.fills);
        for f in &levels {
            self.shadows
                .entry(f.token)
                .or_default()
                .consume(f.price_pips, f.shares_micros)?;
        }
        self.emit(
            ctx,
            out,
            Some(w.id),
            RecordKind::Fill {
                up: w.up,
                down: w.down,
                lock,
                maker: false,
                levels,
            },
        )
    }

    fn walk_leg(&self, w: Window, p: &Pending, leg: &Leg, shares: i64, cash: i64) -> Option<Walk> {
        let empty = ShadowDepth::default();
        fill::walk(
            leg.snapshot.as_ref()?,
            self.shadows.get(&leg.token).unwrap_or(&empty),
            TakeRules {
                token: leg.token,
                cap_pips: leg.cap,
                rate_ppm: w.fee_rate_ppm,
                model_ppm: p.model,
                gate: if p.second.is_some() {
                    GateMode::ReportOnly
                } else {
                    p.gate
                },
            },
            shares,
            cash,
        )
    }

    fn lock_walk(&self, w: Window, p: &Pending, second: &Leg) -> Option<Walk> {
        let upper = self
            .walk_leg(w, p, &p.first, p.target_shares, self.cash)?
            .shares()?
            .min(
                self.walk_leg(w, p, second, p.target_shares, self.cash)?
                    .shares()?,
            );
        let pair = |n| {
            Some((
                self.walk_leg(w, p, &p.first, n, self.cash)?,
                self.walk_leg(w, p, second, n, self.cash)?,
            ))
        };
        let quantity = fill::max_affordable(upper, self.cash, |n| {
            let (up, down) = pair(n)?;
            up.debit()?.checked_add(down.debit()?)
        })?;
        if quantity == 0 {
            return Some(Walk::default());
        }
        let (mut up, down) = pair(quantity)?;
        if up.shares()? != quantity || down.shares()? != quantity {
            return None;
        }
        let edge = fill::paired_edge(&up, &down, w.fee_rate_ppm)?;
        let pass = edge >= fee::GATE_PPM;
        if !pass && p.gate == GateMode::Enforce {
            return Some(Walk {
                fills: Vec::new(),
                rejected: Some(GateFailure {
                    price_pips: up
                        .fills
                        .last()?
                        .price_pips
                        .checked_add(down.fills.last()?.price_pips)?,
                    edge_ppm: Some(edge),
                }),
            });
        }
        up.fills.extend(down.fills);
        for f in &mut up.fills {
            f.edge_ppm = Some(edge);
            f.gate_pass = pass;
        }
        Some(up)
    }
}

fn negative_control(model: u32, fee_rate: u32) -> Option<RecordKind> {
    // The model for this control is exactly the print price in ppm.
    let price_pips = model.checked_div(100)?;
    let edge = fee::edge(model, fee_rate, price_pips)?;
    (edge < fee::GATE_PPM).then_some(RecordKind::GateReject(GateFailure {
        price_pips,
        edge_ppm: Some(edge),
    }))
}

fn best_ask(ctx: &Ctx, token: TokenId) -> Option<u32> {
    ctx.book(token)?.1.best_ask()
}

fn fresh_pair(ctx: &Ctx, first: TokenId, second: TokenId) -> bool {
    let (Some((a, _)), Some((b, _))) = (ctx.book(first), ctx.book(second)) else {
        return false;
    };
    a.abs_diff(*b) <= 1000
        && ctx.at_ms().saturating_sub(*a) <= 1000
        && ctx.at_ms().saturating_sub(*b) <= 1000
}
