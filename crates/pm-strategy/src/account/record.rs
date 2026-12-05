//! Define journal facts and fold them into balances, positions and risk.
//! Validate arithmetic before applying a fact. Rejected: serializing private
//! execution state or coupling recovery to a JSON library.
use super::{Account, AccountVariant, Registration};
use crate::{
    book::Level,
    event::*,
    fill::{Fill, GateFailure},
    market::Ctx,
    market::{Composite, Strike},
    strategy::{Intent, StrategyId},
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Running,
    Throttled,
    PaperPaused,
    InvalidBug,
    Stopped { reason: &'static str },
}

impl Status {
    pub(super) fn entries_halted(self) -> bool {
        matches!(
            self,
            Self::Stopped { .. } | Self::InvalidBug | Self::PaperPaused
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveryError;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub variant: AccountVariant,
    pub strategy_id: StrategyId,
    pub at_ms: u64,
    pub window: Option<WindowId>,
    pub kind: RecordKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordKind {
    Decision {
        intent: Intent,
        evidence: alloc::boxed::Box<DecisionEvidence>,
    },
    Fill {
        up: OutcomeId,
        down: OutcomeId,
        lock: bool,
        maker: bool,
        levels: Vec<Fill>,
        decision_at_ms: u64,
        fill_at_ms: u64,
        avg_price_ppm: Option<u32>,
        fee_micros: i64,
        shares_filled_micros: i64,
    },
    NoFill {
        reason: &'static str,
    },
    GateReject(GateFailure),
    StaleLeg,
    MinSize,
    FeeMismatch {
        observed: FeeSchedule,
        expected: Option<FeeSchedule>,
    },
    RegistryRefuse,
    ExecutionViolation {
        order_limit_pips: u32,
        realised_edge_ppm: Option<i64>,
    },
    WalletFeedMissing,
    PostOnlyReject {
        token: OutcomeId,
        price_pips: u32,
    },
    QueueAdvance {
        token: OutcomeId,
        ahead_micros: i64,
        print_at_ms: u64,
    },
    MakerPrintUnconfirmed {
        count: u64,
    },
    StrikeBasis {
        projected_micros: i64,
        gamma_micros: i64,
        abs_basis_micros: u64,
    },
    BookCatchup {
        decision_at_ms: u64,
        delay_ms: u64,
    },
    PairComplete {
        first_fill_at_ms: u64,
        delay_ms: u64,
    },
    MakerFirstFill {
        delay_ms: u64,
    },
    Merge {
        shares_micros: i64,
        pnl_micros: i64,
        accounting_only: bool,
    },
    QuoteVisible {
        token: OutcomeId,
        price_pips: u32,
        shares_micros: i64,
        ahead_micros: i64,
        q_own_only: bool,
    },
    QuoteCancel {
        token: OutcomeId,
        reason: &'static str,
    },
    Settle {
        up_won: bool,
        payoff_micros: i64,
        pnl_micros: i64,
        single_leg_pnl_micros: Option<i64>,
        edge_ppm: Option<i64>,
    },
    Status {
        status: Status,
        reason: &'static str,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub wallet_feed_missing: bool,
    pub single_leg_pnl_micros: i64,
    pub merged_sets_micros: i64,
    pub paired_windows_with_fill: u64,
    pub completed_pair_windows: u64,
    pub trades: u64,
    pub wins: u64,
    pub losses: u64,
    pub gate_rejects: u64,
    pub gate_report_fail: u64,
    pub stale_leg: u64,
    pub no_fill: u64,
    pub min_size_skips: u64,
    pub fee_mismatch: u64,
    pub q_own_only: u64,
    pub fees_micros: i64,
    pub closed_shares_micros: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub up: OutcomeId,
    pub down: OutcomeId,
    pub up_shares: i64,
    pub down_shares: i64,
    pub cost_micros: i64,
    pub fees_micros: i64,
    pub lock: bool,
    pub maker: bool,
    pub up_cost_micros: i64,
    pub down_cost_micros: i64,
}

impl Position {
    fn add(&mut self, fill: &Fill) -> Option<()> {
        if fill.shares_micros <= 0 || fill.fee_micros < 0 || fill.cost_micros <= 0 {
            return None;
        }
        let (shares, cost) = if fill.token == self.up {
            (&mut self.up_shares, &mut self.up_cost_micros)
        } else if fill.token == self.down {
            (&mut self.down_shares, &mut self.down_cost_micros)
        } else {
            return None;
        };
        *shares = shares.checked_add(fill.shares_micros)?;
        *cost = cost.checked_add(fill.cost_micros)?;
        self.cost_micros = self.cost_micros.checked_add(fill.cost_micros)?;
        self.fees_micros = self.fees_micros.checked_add(fill.fee_micros)?;
        Some(())
    }

    fn payoff(self, up_won: bool) -> Option<(i64, i64)> {
        let payoff = if up_won {
            self.up_shares
        } else {
            self.down_shares
        };
        Some((
            payoff,
            payoff
                .checked_sub(self.cost_micros)?
                .checked_sub(self.fees_micros)?,
        ))
    }
}

fn increment(value: &mut u64) -> Option<()> {
    *value = value.checked_add(1)?;
    Some(())
}

impl Account {
    pub(super) fn fold(&mut self, record: &Record) -> Option<()> {
        match &record.kind {
            RecordKind::Decision {
                intent: Intent::Take { .. } | Intent::Lock { .. },
                evidence,
            } if evidence.counted && evidence.order.order_limit_pips.is_some() => {
                let attempts = self.attempts.entry(record.window?).or_default();
                *attempts = attempts.checked_add(1)?;
                Some(())
            }
            RecordKind::Fill {
                up,
                down,
                lock,
                maker,
                levels,
                ..
            } => self.fold_fill(record.window?, (*up, *down), *lock, *maker, levels),
            RecordKind::Settle {
                up_won,
                payoff_micros,
                pnl_micros,
                ..
            } => self.fold_settle(record.window?, *up_won, *payoff_micros, *pnl_micros),
            RecordKind::Merge {
                shares_micros,
                pnl_micros,
                accounting_only: true,
            } => self.fold_merge(record.window?, *shares_micros, *pnl_micros),
            RecordKind::MakerFirstFill { .. } if matches!(self.id.0, "S024" | "S022") => {
                increment(&mut self.counters.paired_windows_with_fill)
            }
            RecordKind::PairComplete { .. } => increment(&mut self.counters.completed_pair_windows),
            RecordKind::WalletFeedMissing => {
                self.counters.wallet_feed_missing = true;
                Some(())
            }
            RecordKind::NoFill { .. } => increment(&mut self.counters.no_fill),
            RecordKind::GateReject(_) => increment(&mut self.counters.gate_rejects),
            RecordKind::StaleLeg => increment(&mut self.counters.stale_leg),
            RecordKind::MinSize => increment(&mut self.counters.min_size_skips),
            RecordKind::FeeMismatch { .. } => {
                let window = record.window?;
                increment(&mut self.counters.fee_mismatch)?;
                self.fee_blocked.insert((window.asset, window.len_s));
                Some(())
            }
            RecordKind::QuoteVisible {
                q_own_only: true, ..
            } => increment(&mut self.counters.q_own_only),
            RecordKind::Status { status, .. } => {
                self.status = *status;
                Some(())
            }
            _ => Some(()),
        }
    }

    fn fold_fill(
        &mut self,
        id: WindowId,
        (up, down): (OutcomeId, OutcomeId),
        lock: bool,
        maker: bool,
        levels: &[Fill],
    ) -> Option<()> {
        if self.id.0 == "S035"
            || up == down
            || levels.is_empty()
            || levels.len() >= 20_000
            || (lock && maker)
        {
            return None;
        }
        let mut position = self.positions.get(&id).copied().unwrap_or(Position {
            up,
            down,
            up_shares: 0,
            down_shares: 0,
            cost_micros: 0,
            fees_micros: 0,
            lock,
            maker,
            up_cost_micros: 0,
            down_cost_micros: 0,
        });
        if position.up != up
            || position.down != down
            || position.lock != lock
            || position.maker != maker
            || (!maker && self.positions.contains_key(&id))
        {
            return None;
        }
        let mut cash = self.cash;
        let mut counters = self.counters;
        for f in levels {
            position.add(f)?;
            cash = cash.checked_sub(f.cost_micros)?.checked_sub(f.fee_micros)?;
            counters.fees_micros = counters.fees_micros.checked_add(f.fee_micros)?;
            if !maker && !f.gate_pass {
                increment(&mut counters.gate_report_fail)?;
            }
        }
        if cash < 0
            || (lock && position.up_shares != position.down_shares)
            || (!lock && !maker && position.up_shares > 0 && position.down_shares > 0)
        {
            return None;
        }
        self.cash = cash;
        self.counters = counters;
        self.positions.insert(id, position);
        Some(())
    }

    fn fold_settle(&mut self, id: WindowId, up_won: bool, payoff: i64, pnl: i64) -> Option<()> {
        let p = *self.positions.get(&id)?;
        if p.payoff(up_won)? != (payoff, pnl) {
            return None;
        }
        let cash = self.cash.checked_add(payoff)?;
        let total = self.pnl.checked_add(pnl)?;
        let equity = self.b0_micros.checked_add(total)?;
        let peak = self.peak.max(equity);
        let dd = drawdown(peak, equity)?;
        let mut counters = self.counters;
        if matches!(self.id.0, "S024" | "S022") {
            counters.single_leg_pnl_micros = counters.single_leg_pnl_micros.checked_add(pnl)?;
        }
        increment(&mut counters.trades)?;
        if pnl > 0 {
            increment(&mut counters.wins)?;
        } else {
            increment(&mut counters.losses)?;
        }
        let shares = if p.lock {
            p.up_shares
        } else {
            p.up_shares.checked_add(p.down_shares)?
        };
        counters.closed_shares_micros = counters.closed_shares_micros.checked_add(shares)?;
        self.cash = cash;
        self.pnl = total;
        self.peak = peak;
        self.max_dd = self.max_dd.max(dd);
        self.counters = counters;
        self.positions.remove(&id);
        self.status = self.risk_status(dd);
        Some(())
    }

    pub(super) fn settle(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        up_won: bool,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        let Some(position) = self.positions.get(&id) else {
            return Some(());
        };
        let (payoff_micros, pnl_micros) = position.payoff(up_won)?;
        let settled_shares = if position.lock {
            position.up_shares
        } else {
            position.up_shares.checked_add(position.down_shares)?
        };
        let prior = self.status;
        self.emit(
            ctx,
            out,
            Some(id),
            RecordKind::Settle {
                up_won,
                payoff_micros,
                pnl_micros,
                single_leg_pnl_micros: matches!(self.id.0, "S024" | "S022").then_some(pnl_micros),
                edge_ppm: i64::try_from(
                    i128::from(pnl_micros)
                        .checked_mul(1_000_000)?
                        .checked_div(i128::from(settled_shares))
                        .unwrap_or_default(),
                )
                .ok(),
            },
        )?;
        if self.status != prior && self.status.entries_halted() {
            self.clear_orders();
        }
        self.log_risk_change(ctx, id, prior, out)
    }

    pub(super) fn log_risk_change(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        prior: Status,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if self.status != prior {
            let reason = match self.status {
                Status::Stopped { reason } => reason,
                Status::PaperPaused => "paper_stop",
                Status::Throttled => "drawdown_throttle",
                Status::Running => "drawdown_recovered",
                Status::InvalidBug => "realised_gate",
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
        Some(())
    }

    pub(super) fn risk_status(&self, dd: u32) -> Status {
        let Some(card) = self.card else {
            return self.status;
        };
        if self.status.entries_halted() {
            return self.status;
        }
        if card.dd_exempt {
            return if card.paper_stop_ppm.is_some_and(|stop| dd >= stop) {
                Status::PaperPaused
            } else {
                Status::Running
            };
        }
        if dd >= card.dd_stop_ppm {
            Status::Stopped { reason: "drawdown" }
        } else if dd >= card.dd_throttle_ppm
            || (self.status == Status::Throttled && dd.saturating_mul(2) >= card.dd_throttle_ppm)
        {
            Status::Throttled
        } else {
            Status::Running
        }
    }
}

pub(super) fn drawdown(peak: i64, equity: i64) -> Option<u32> {
    let delta = u128::try_from(peak.checked_sub(equity)?).ok()?;
    u32::try_from(
        delta
            .checked_mul(1_000_000)?
            .checked_div(u128::try_from(peak).ok()?)?,
    )
    .ok()
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OrderEvidence {
    pub token: Option<OutcomeId>,
    pub pm_ppm: Option<u32>,
    pub a_max_pips: Option<u32>,
    pub gate_margin_ppm: Option<i64>,
    pub e_mid_ppm: Option<i64>,
    pub e_paid_ppm: Option<i64>,
    pub order_limit_pips: Option<u32>,
    pub shares_target_micros: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BookEvidence {
    pub token: OutcomeId,
    pub age_ms: Option<u64>,
    pub verified_age_ms: Option<u64>,
    pub best_bid_pips: Option<u32>,
    pub best_ask_pips: Option<u32>,
    pub spread_pips: Option<u32>,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    pub bid_depth5_usd_micros: i64,
    pub ask_depth5_usd_micros: i64,
    pub ws_gap: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecisionEvidence {
    pub ts_rx_ms: u64,
    pub runtime_sha: Option<&'static str>,
    pub registration: Option<Registration>,
    pub counted: bool,
    pub slug: alloc::string::String,
    pub asset: Asset,
    pub horizon_s: u32,
    pub t_rel_s: i64,
    pub strike: Option<Strike>,
    pub composite: Option<Composite>,
    pub sig1_ppb: Option<u128>,
    pub fvn_up_ppm: Option<u32>,
    pub fvtw_up_ppm: Option<u32>,
    pub p_model_ppm: Option<u32>,
    pub books: [BookEvidence; 2],
    pub fee_schedule: Option<FeeSchedule>,
    pub order: OrderEvidence,
    pub khat_proj_micros: Option<i64>,
    pub seeded_quotes: bool,
}
