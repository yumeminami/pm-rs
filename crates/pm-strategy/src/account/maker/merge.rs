//! Realize one USDC per matched maker set. Allocate each leg's cost pro rata
//! and leave residual inventory for resolution. Rejected: pricing an exit
//! from the displayed market or charging simulated gas.
use super::super::Status;
use super::*;

impl Account {
    pub(in crate::account) fn merge_pair(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        out: &mut Vec<Record>,
    ) -> Option<bool> {
        let p = self.positions.get(&id)?;
        let qty = p.up_shares.min(p.down_shares);
        if qty == 0 {
            return Some(false);
        }
        let pnl = qty
            .checked_sub(allocate(p.up_cost_micros, p.up_shares, qty)?)?
            .checked_sub(allocate(p.down_cost_micros, p.down_shares, qty)?)?;
        let prior = self.status;
        self.emit(
            ctx,
            out,
            Some(id),
            RecordKind::Merge {
                shares_micros: qty,
                pnl_micros: pnl,
                accounting_only: true,
            },
        )?;
        if self.status != prior {
            let reason = match self.status {
                Status::Stopped { reason } => reason,
                Status::Throttled => "drawdown_throttle",
                _ => "drawdown_recovered",
            };
            self.emit(
                ctx,
                out,
                Some(id),
                RecordKind::Status {
                    status: self.status,
                    reason,
                },
            )?;
        }
        Some(true)
    }

    pub(in crate::account) fn fold_merge(
        &mut self,
        id: WindowId,
        qty: i64,
        pnl: i64,
    ) -> Option<()> {
        let mut p = *self.positions.get(&id)?;
        if !p.maker || qty <= 0 || qty != p.up_shares.min(p.down_shares) {
            return None;
        }
        let up = allocate(p.up_cost_micros, p.up_shares, qty)?;
        let down = allocate(p.down_cost_micros, p.down_shares, qty)?;
        if qty.checked_sub(up)?.checked_sub(down)? != pnl {
            return None;
        }
        p.up_cost_micros = p.up_cost_micros.checked_sub(up)?;
        p.down_cost_micros = p.down_cost_micros.checked_sub(down)?;
        p.cost_micros = p.cost_micros.checked_sub(up)?.checked_sub(down)?;
        p.up_shares = p.up_shares.checked_sub(qty)?;
        p.down_shares = p.down_shares.checked_sub(qty)?;
        let cash = self.cash.checked_add(qty)?;
        let total = self.pnl.checked_add(pnl)?;
        let equity = self.b0_micros.checked_add(total)?;
        let peak = self.peak.max(equity);
        let dd = super::super::record::drawdown(peak, equity)?;
        let mut counters = self.counters;
        counters.merged_sets_micros = counters.merged_sets_micros.checked_add(qty)?;
        counters.closed_shares_micros = counters.closed_shares_micros.checked_add(qty)?;
        counters.trades = counters.trades.checked_add(1)?;
        if pnl > 0 {
            counters.wins = counters.wins.checked_add(1)?;
        } else {
            counters.losses = counters.losses.checked_add(1)?;
        }
        if p.up_shares == 0 && p.down_shares == 0 {
            self.positions.remove(&id);
        } else {
            self.positions.insert(id, p);
        }
        self.cash = cash;
        self.pnl = total;
        self.peak = peak;
        self.max_dd = self.max_dd.max(dd);
        self.counters = counters;
        self.status = self.risk_status(dd);
        Some(())
    }
}

fn allocate(cost: i64, shares: i64, qty: i64) -> Option<i64> {
    i64::try_from(
        i128::from(cost)
            .checked_mul(i128::from(qty))?
            .checked_div(i128::from(shares))?,
    )
    .ok()
}
