//! Apply registration and data kill triggers at the account boundary.
//! Missing evidence blocks entries. Rejected: sharing card policy across accounts.
use super::record::{RecordKind, Status};
use super::*;

impl Account {
    pub(super) fn orders_allowed(
        &mut self,
        ctx: &Ctx,
        w: Window,
        out: &mut Vec<Record>,
    ) -> Option<bool> {
        if self
            .registered
            .is_none_or(|r| r.registered_at_ms > ctx.at_ms())
        {
            if self.registry_refused.insert(w.id) {
                self.emit(ctx, out, Some(w.id), RecordKind::RegistryRefuse)?;
            }
            return Some(false);
        }
        let class = (w.id.asset, w.len_s);
        Some(
            !ctx.spot_paused(w.id.asset)
                && !ctx.clock_paused()
                && !ctx.feed_gap(&w)
                && !self.fee_blocked.contains(&class)
                && ctx.fee_schedule(w.id).is_some_and(|fee| {
                    self.fee_expectations.get(&class) == Some(&fee) && fee.exponent == 1
                }),
        )
    }

    pub(crate) fn audit_registration(
        &mut self,
        ctx: &Ctx,
        spec: &StrategySpec,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if self
            .registered
            .is_none_or(|r| r.registered_at_ms > ctx.at_ms())
        {
            for w in ctx
                .windows()
                .filter(|w| w.len_s == spec.horizon_s && spec.assets.contains(&w.id.asset))
            {
                if self.registry_refused.insert(w.id) {
                    self.emit(ctx, out, Some(w.id), RecordKind::RegistryRefuse)?;
                }
            }
        }
        Some(())
    }

    pub(super) fn audit_data(
        &mut self,
        ctx: &Ctx,
        event: &Event,
        spec: &StrategySpec,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        match *event {
            Event::FeeSchedule { window, .. }
                if spec.horizon_s == window.len_s && spec.assets.contains(&window.asset) =>
            {
                let class = (window.asset, window.len_s);
                let expected = self.fee_expectations.get(&class).copied();
                let observed = ctx.fee_schedule(window)?;
                if expected != Some(observed) || observed.exponent != 1 {
                    self.fee_blocked.insert(class);
                    self.emit(
                        ctx,
                        out,
                        Some(window),
                        RecordKind::FeeMismatch { observed, expected },
                    )?;
                    let windows: Vec<_> = ctx
                        .windows()
                        .filter(|w| (w.id.asset, w.len_s) == class)
                        .map(|w| w.id)
                        .collect();
                    for id in windows {
                        self.pending.remove(&id);
                        self.delayed.remove(&id);
                        self.clear_maker(ctx, id, out)?;
                    }
                }
            }
            Event::Print(p)
                if self.id.0 == "S018"
                    && p.wallet_tag.is_none()
                    && !self.counters.wallet_feed_missing =>
            {
                self.emit(
                    ctx,
                    out,
                    Some(ctx.for_token(p.token)?.id),
                    RecordKind::WalletFeedMissing,
                )?;
            }
            _ => (),
        }
        Some(())
    }

    pub(super) fn invalid_bug(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        self.clear_orders();
        self.emit(
            ctx,
            out,
            Some(id),
            RecordKind::Status {
                status: Status::InvalidBug,
                reason: "realised_gate",
            },
        )
    }
}
