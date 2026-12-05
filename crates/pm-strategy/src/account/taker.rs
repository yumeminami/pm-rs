//! Schedule taker observations and commit executable plans. Both pair legs
//! are priced and cash-checked before either is booked. Missing books expire.
//! Rejected: filling before an eligible receipt or retrying a priced IOC.
use super::{Account, OrderEvidence, Record, RecordKind};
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
    token: OutcomeId,
    cap: u32,
    snapshot: Option<Book>,
}

impl Leg {
    fn new(token: OutcomeId, cap: u32) -> Self {
        Self {
            token,
            cap,
            snapshot: None,
        }
    }
}

pub(super) struct Pending {
    first: Leg,
    second: Option<Leg>,
    ready: u64,
    pub(super) check_at: u64,
    expires: u64,
    rate: u32,
    target_shares: i64,
    model: Option<u32>,
    decision_mid: Option<u32>,
    gate: GateMode,
}

impl Account {
    pub(super) fn wake_takers(&mut self, token: OutcomeId, at: u64) {
        for pending in self.pending.values_mut() {
            if at >= pending.ready
                && (pending.first.token == token
                    || pending
                        .second
                        .as_ref()
                        .is_some_and(|leg| leg.token == token))
            {
                pending.check_at = pending.check_at.min(at);
            }
        }
    }

    pub(super) fn execute_due(&mut self, ctx: &Ctx, out: &mut Vec<Record>) -> Option<()> {
        let due: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.check_at <= ctx.at_ms())
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let mut pending = self.pending.remove(&id)?;
            let Some(w) = ctx.window(id).copied() else {
                continue;
            };
            for leg in core::iter::once(&mut pending.first).chain(pending.second.iter_mut()) {
                leg.snapshot = ctx
                    .book(leg.token)
                    .filter(|(at, _)| *at <= pending.ready && ctx.book_fresh(leg.token))
                    .map(|(_, book)| book.clone());
            }
            if pending.first.snapshot.is_none()
                || pending
                    .second
                    .as_ref()
                    .is_some_and(|leg| leg.snapshot.is_none())
            {
                if ctx.at_ms() < pending.expires {
                    pending.check_at = pending.expires;
                    self.pending.insert(id, pending);
                    continue;
                }
                self.emit(
                    ctx,
                    out,
                    Some(id),
                    RecordKind::NoFill {
                        reason: "no_snapshot",
                    },
                )?;
                continue;
            }
            self.execute(ctx, w, &pending, out)?;
        }
        Some(())
    }

    pub(super) fn enter_taker(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        spec: &StrategySpec,
        intent: Intent,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if self.positions.contains_key(&id)
            || self.pending.contains_key(&id)
            || self.attempts.get(&id).copied().unwrap_or_default() >= 3
        {
            return Some(());
        }
        let Some(w) = ctx.window(id) else {
            return Some(());
        };
        let (token, pair, model) = route(*w, intent)?;
        if !self.orders_allowed(ctx, *w, out)? {
            return Some(());
        }
        let mid = ctx.mid(token);
        let rate = w.fee_rate_ppm;
        if self.id.0 == "S035" {
            return self.reject_negative_control(ctx, *w, intent, token, out);
        }
        if pair.is_some_and(|other| !fresh_pair(ctx, token, other)) {
            self.decision(ctx, *w, intent, OrderEvidence::default(), out)?;
            return self.emit(ctx, out, Some(id), RecordKind::StaleLeg);
        }
        let Some(ask) = best_ask(ctx, token) else {
            self.decision(ctx, *w, intent, OrderEvidence::default(), out)?;
            return self.emit(
                ctx,
                out,
                Some(id),
                RecordKind::NoFill {
                    reason: "no_decision_book",
                },
            );
        };
        let mut evidence = gate_evidence(token, model, mid, rate, w.tick_pips, ask)?;
        let mut cap = ask.checked_add(200)?.min(9999);
        if spec.gate == GateMode::Enforce {
            let Some(maximum) = evidence.a_max_pips else {
                return Some(());
            };
            if maximum < ask {
                let edge = evidence.e_mid_ppm;
                self.decision(ctx, *w, intent, evidence, out)?;
                return self.emit(
                    ctx,
                    out,
                    Some(id),
                    RecordKind::GateReject(GateFailure {
                        price_pips: ask,
                        edge_ppm: edge,
                    }),
                );
            }
            cap = cap.min(maximum);
        }
        if self.id.0 == "S034" {
            cap = cap.min(300);
        }
        let first = Leg::new(token, cap);
        let second = pair.and_then(|token| lock_leg(ctx, token));
        if pair.is_some() && second.is_none() {
            return Some(());
        }
        let target_shares = self.taker_size(&first, second.as_ref(), rate)?;
        let ready = ctx.at_ms().checked_add(self.latency_ms)?;
        let expires = self.taker_expiry(*w, ready)?;
        if ready > expires {
            return Some(());
        }
        evidence.order_limit_pips = Some(cap);
        evidence.shares_target_micros = Some(target_shares);
        self.decision(ctx, *w, intent, evidence, out)?;
        self.pending.insert(
            id,
            Pending {
                first,
                second,
                ready,
                check_at: ready,
                expires,
                rate,
                target_shares,
                model,
                decision_mid: mid,
                gate: spec.gate,
            },
        );
        Some(())
    }

    fn taker_expiry(&self, window: Window, ready: u64) -> Option<u64> {
        let deadline = ready.checked_add(3000)?;
        if self.id.0 == "S034" {
            // This control deliberately observes the post-close market.
            return Some(deadline);
        }
        Some(deadline.min(window.time_ms(u64::from(window.len_s))?.saturating_sub(1)))
    }

    fn reject_negative_control(
        &mut self,
        ctx: &Ctx,
        w: Window,
        intent: Intent,
        token: OutcomeId,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let Intent::Take {
            p_model_ppm: Some(model),
            ..
        } = intent
        else {
            return None;
        };
        let rejection = negative_control(model, w.fee_rate_ppm)?;
        self.decision(
            ctx,
            w,
            intent,
            OrderEvidence {
                token: Some(token),
                pm_ppm: ctx.mid(token),
                ..Default::default()
            },
            out,
        )?;
        self.emit(ctx, out, Some(w.id), rejection)
    }

    fn taker_size(&self, first: &Leg, second: Option<&Leg>, rate: u32) -> Option<i64> {
        let budget = self.raw_budget()?;
        let qty = if let Some(other) = second {
            fill::whole_shares_at(budget, &[(first.cap, rate), (other.cap, rate)])?
        } else {
            fill::whole_shares(budget, first.cap, rate)?
        };
        self.throttle_size(qty)
    }

    fn execute(&mut self, ctx: &Ctx, w: Window, p: &Pending, out: &mut Vec<Record>) -> Option<()> {
        let (mut result, lock) = if let Some(second) = &p.second {
            (self.lock_walk(p, second)?, true)
        } else {
            (
                self.walk_leg(p, &p.first, p.target_shares, self.cash)?,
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
        if !lock {
            let edge = match p.model.zip(p.decision_mid) {
                Some((model, mid)) => Some(realised_edge(&result, model, mid, p.rate)?),
                None => None,
            };
            if result.fills.iter().any(|f| f.price_pips > p.first.cap)
                || (p.gate == GateMode::Enforce && edge.is_none_or(|e| e < fee::GATE_PPM))
            {
                self.emit(
                    ctx,
                    out,
                    Some(w.id),
                    RecordKind::ExecutionViolation {
                        order_limit_pips: p.first.cap,
                        realised_edge_ppm: edge,
                    },
                )?;
                return self.invalid_bug(ctx, w.id, out);
            }
            for f in &mut result.fills {
                f.edge_ppm = edge;
                f.gate_pass = edge.is_some_and(|e| e >= fee::GATE_PPM);
            }
        }
        let levels = core::mem::take(&mut result.fills);
        for f in &levels {
            self.shadows
                .entry(f.token)
                .or_insert_with(|| ShadowDepth::new(self.depth_fraction_ppm))
                .consume(f.price_pips, f.shares_micros)?;
        }
        self.emit(
            ctx,
            out,
            Some(w.id),
            Self::fill_record(
                w,
                lock,
                false,
                levels,
                p.ready.checked_sub(self.latency_ms)?,
                ctx.at_ms(),
            )?,
        )
    }

    fn walk_leg(&self, p: &Pending, leg: &Leg, shares: i64, cash: i64) -> Option<Walk> {
        let empty = ShadowDepth::new(self.depth_fraction_ppm);
        fill::walk(
            leg.snapshot.as_ref()?,
            self.shadows.get(&leg.token).unwrap_or(&empty),
            TakeRules {
                token: leg.token,
                cap_pips: leg.cap,
                rate_ppm: p.rate,
                model_ppm: p.model,
                mid_ppm: p.decision_mid,
            },
            shares,
            cash,
        )
    }

    fn lock_walk(&self, p: &Pending, second: &Leg) -> Option<Walk> {
        let upper = self
            .walk_leg(p, &p.first, p.target_shares, self.cash)?
            .shares()?
            .min(
                self.walk_leg(p, second, p.target_shares, self.cash)?
                    .shares()?,
            );
        let pair = |n| {
            Some((
                self.walk_leg(p, &p.first, n, self.cash)?,
                self.walk_leg(p, second, n, self.cash)?,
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
        let edge = fill::paired_edge(&up, &down, p.rate)?;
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

fn lock_leg(ctx: &Ctx, token: OutcomeId) -> Option<Leg> {
    Some(Leg::new(
        token,
        best_ask(ctx, token)?.checked_add(200)?.min(9999),
    ))
}

fn best_ask(ctx: &Ctx, token: OutcomeId) -> Option<u32> {
    ctx.book(token)?.1.best_ask()
}

fn fresh_pair(ctx: &Ctx, first: OutcomeId, second: OutcomeId) -> bool {
    let (Some((a, _)), Some((b, _))) = (ctx.book(first), ctx.book(second)) else {
        return false;
    };
    a.abs_diff(*b) <= 1000
        && ctx.at_ms().saturating_sub(*a) <= 1000
        && ctx.at_ms().saturating_sub(*b) <= 1000
}

pub(crate) fn realised_edge(walk: &Walk, model: u32, mid: u32, rate: u32) -> Option<i64> {
    let weighted = walk.fills.iter().try_fold(0_i128, |sum, f| {
        sum.checked_add(i128::from(f.price_pips).checked_mul(i128::from(f.shares_micros))?)
    })?;
    let numerator = weighted.checked_mul(100)?;
    let shares = i128::from(walk.shares()?);
    let paid = numerator
        .checked_add(shares.checked_sub(1)?)?
        .checked_div(shares)?;
    fee::mid_edge(model, mid, rate, u32::try_from(paid).ok()?)
}

fn route(w: Window, intent: Intent) -> Option<(OutcomeId, Option<OutcomeId>, Option<u32>)> {
    match intent {
        Intent::Take { token, p_model_ppm } if w.other(token).is_some() => {
            Some((token, None, p_model_ppm))
        }
        Intent::Lock { up, down } if up == w.up && down == w.down => Some((up, Some(down), None)),
        _ => None,
    }
}

fn gate_evidence(
    token: OutcomeId,
    model: Option<u32>,
    mid: Option<u32>,
    rate: u32,
    tick: u32,
    ask: u32,
) -> Option<OrderEvidence> {
    let mut evidence = OrderEvidence {
        token: Some(token),
        pm_ppm: mid,
        ..Default::default()
    };
    if let Some(model) = model {
        let paid = ask.checked_mul(100)?;
        evidence.e_paid_ppm = Some(fee::paid_edge(model, rate, paid)?);
        if let Some(mid) = mid {
            evidence.a_max_pips = Some(fee::max_ask(model, mid, rate, tick)?);
            evidence.e_mid_ppm = Some(fee::mid_edge(model, mid, rate, paid)?);
            evidence.gate_margin_ppm = evidence.e_mid_ppm;
        }
    }
    Some(evidence)
}

#[cfg(test)]
mod tests;
