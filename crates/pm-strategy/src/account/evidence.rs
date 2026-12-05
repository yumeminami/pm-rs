//! Capture decision-time observations for Program serialization and hashing.
//! Evidence uses the same market state as the signal. Rejected: recreating a
//! decision snapshot after the order has filled.
use super::record::{BookEvidence, DecisionEvidence, OrderEvidence, RecordKind};
use super::*;
use crate::{book::Level, fill::Fill};
use alloc::{boxed::Box, format};

pub(super) struct Catchup {
    at: u64,
    up: bool,
    target: u32,
}

impl Account {
    pub(super) fn decision(
        &mut self,
        ctx: &Ctx,
        w: Window,
        intent: Intent,
        order: OrderEvidence,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let now = ctx.at_ms() / 1000;
        let t_rel_s = i64::try_from(i128::from(now).checked_sub(i128::from(w.id.t0_s))?).ok()?;
        let composite = ctx.composite(w.id.asset);
        let fv = |twap| ctx.fv(&w, now, composite?.price_micros, twap);
        let books = [book_evidence(ctx, w.up), book_evidence(ctx, w.down)];
        let p_model_ppm = match intent {
            Intent::Take { p_model_ppm, .. } => p_model_ppm,
            Intent::MakerSingle { token, policy, .. } => Some(if token == w.up {
                policy.fv_up_ppm
            } else {
                1_000_000_u32.checked_sub(policy.fv_up_ppm)?
            }),
            Intent::MakerPair { policy, .. } => Some(policy.fv_up_ppm),
            _ => None,
        };
        let khat_proj_micros = if self.id.0 == "S101" {
            crate::strategies::s101::projection(ctx, w.id, w.id.t0_s.checked_sub(now)?)
                .map(|(_, p)| p)
        } else {
            None
        };
        if let Some(projection) = khat_proj_micros {
            self.projections.insert(w.id, projection);
        }
        if self.id.0 == "S066" {
            if let (Some(p), Some(token)) = (p_model_ppm, order.token) {
                let up = token == w.up;
                let target = if up { p } else { 1_000_000_u32.checked_sub(p)? };
                self.catchups.entry(w.id).or_insert(Catchup {
                    at: ctx.at_ms(),
                    up,
                    target,
                });
            }
        }
        let seeded_quotes = books
            .iter()
            .all(|b| b.best_bid_pips == Some(4900) && b.best_ask_pips == Some(5100));
        let asset = match w.id.asset {
            Asset::Btc => "btc",
            Asset::Eth => "eth",
        };
        let evidence = DecisionEvidence {
            ts_rx_ms: ctx.at_ms(),
            runtime_sha: self.runtime_sha,
            registration: self.registered,
            counted: self
                .registered
                .is_some_and(|r| ctx.at_ms() >= r.registered_at_ms),
            slug: format!("{asset}-updown-{}m-{}", w.len_s / 60, w.id.t0_s),
            asset: w.id.asset,
            horizon_s: w.len_s,
            t_rel_s,
            strike: ctx.strike(&w),
            composite,
            sig1_ppb: ctx.sigma_ppb(w.id.asset),
            fvn_up_ppm: fv(false),
            fvtw_up_ppm: fv(true),
            p_model_ppm,
            books,
            fee_schedule: ctx.fee_schedule(w.id),
            order,
            khat_proj_micros,
            seeded_quotes,
        };
        self.emit(
            ctx,
            out,
            Some(w.id),
            RecordKind::Decision {
                intent,
                evidence: Box::new(evidence),
            },
        )
    }

    pub(super) fn audit_signal(
        &mut self,
        ctx: &Ctx,
        event: &Event,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        match *event {
            Event::StrikeKnown {
                window,
                k_micros,
                source: StrikeSource::Gamma,
                ..
            } => {
                if let Some(projected_micros) = self.projections.remove(&window) {
                    self.emit(
                        ctx,
                        out,
                        Some(window),
                        RecordKind::StrikeBasis {
                            projected_micros,
                            gamma_micros: k_micros,
                            abs_basis_micros: k_micros.abs_diff(projected_micros),
                        },
                    )?;
                }
            }
            Event::Book { token, .. } => {
                let w = ctx.for_token(token)?;
                if token == w.up {
                    if let (Some(mid), Some(c)) = (ctx.mid(token), self.catchups.get(&w.id)) {
                        if if c.up {
                            mid >= c.target
                        } else {
                            mid <= c.target
                        } {
                            let c = self.catchups.remove(&w.id)?;
                            self.emit(
                                ctx,
                                out,
                                Some(w.id),
                                RecordKind::BookCatchup {
                                    decision_at_ms: c.at,
                                    delay_ms: ctx.at_ms().checked_sub(c.at)?,
                                },
                            )?;
                        }
                    }
                }
            }
            _ => (),
        }
        Some(())
    }

    pub(super) fn fill_record(
        w: Window,
        lock: bool,
        maker: bool,
        levels: Vec<Fill>,
        decision_at_ms: u64,
        fill_at_ms: u64,
    ) -> Option<RecordKind> {
        let (shares, weighted, fee) =
            levels
                .iter()
                .try_fold((0_i64, 0_i128, 0_i64), |(n, weighted, fee), f| {
                    Some((
                        n.checked_add(f.shares_micros)?,
                        weighted.checked_add(
                            i128::from(f.price_pips).checked_mul(i128::from(f.shares_micros))?,
                        )?,
                        fee.checked_add(f.fee_micros)?,
                    ))
                })?;
        let avg_price_ppm =
            u32::try_from(weighted.checked_mul(100)?.checked_div(i128::from(shares))?).ok();
        Some(RecordKind::Fill {
            up: w.up,
            down: w.down,
            lock,
            maker,
            levels,
            decision_at_ms,
            fill_at_ms,
            avg_price_ppm,
            fee_micros: fee,
            shares_filled_micros: shares,
        })
    }
}

fn book_evidence(ctx: &Ctx, token: OutcomeId) -> BookEvidence {
    let book = ctx.book(token);
    let best_bid_pips = book.and_then(|(_, b)| b.best_bid());
    let best_ask_pips = book.and_then(|(_, b)| b.best_ask());
    let levels = |side: fn(&crate::book::Book) -> &[Level]| -> Vec<Level> {
        book.into_iter()
            .flat_map(|(_, b)| side(b).iter().copied().take(10))
            .collect()
    };
    let bids = levels(crate::book::Book::bids);
    let asks = levels(crate::book::Book::asks);
    BookEvidence {
        token,
        age_ms: book.and_then(|(at, _)| ctx.at_ms().checked_sub(*at)),
        verified_age_ms: ctx.verified_age_ms(token),
        best_bid_pips,
        best_ask_pips,
        spread_pips: best_ask_pips
            .zip(best_bid_pips)
            .and_then(|(a, b)| a.checked_sub(b)),
        bid_depth5_usd_micros: depth(&bids),
        ask_depth5_usd_micros: depth(&asks),
        bids,
        asks,
        ws_gap: ctx.ws_gap(token),
    }
}

fn depth(levels: &[Level]) -> i64 {
    let total = levels.iter().take(5).fold(0_i128, |sum, level| {
        sum.saturating_add(
            i128::from(level.size_micros).saturating_mul(i128::from(level.price.pips())),
        )
    });
    i64::try_from(total / 10_000).unwrap_or(i64::MAX)
}
