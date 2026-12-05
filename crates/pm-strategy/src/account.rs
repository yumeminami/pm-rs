//! Own isolated balances, positions and execution state. The live path applies
//! the same durable facts as recovery. Arithmetic or invalid transitions stop
//! this account. Rejected: cross-account risk or settlement inference.
use crate::{book::ShadowDepth, event::*, market::Ctx, strategy::*};
use alloc::{collections::BTreeMap, vec::Vec};

mod maker;
mod record;
mod taker;
pub use record::{Counters, Position, Record, RecordKind, RecoveryError, Status};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RiskCard {
    pub dd_throttle_ppm: u32,
    pub throttle_size_multiplier_ppm: u32,
    pub dd_stop_ppm: u32,
}

pub struct Account {
    id: StrategyId,
    b0_micros: i64,
    latency_ms: u64,
    card: Option<RiskCard>,
    cash: i64,
    pnl: i64,
    peak: i64,
    max_dd: u32,
    counters: Counters,
    status: Status,
    positions: BTreeMap<WindowId, Position>,
    shadows: BTreeMap<TokenId, ShadowDepth>,
    pending: BTreeMap<WindowId, taker::Pending>,
    makers: BTreeMap<WindowId, maker::Maker>,
    delayed: BTreeMap<WindowId, (u64, Intent)>,
}

impl Account {
    pub fn new(
        id: StrategyId,
        b0_micros: i64,
        latency_ms: u64,
        card: Option<RiskCard>,
    ) -> Option<Self> {
        if b0_micros <= 0
            || ![500, 1000, 2000].contains(&latency_ms)
            || card.is_some_and(|c| {
                c.dd_throttle_ppm > c.dd_stop_ppm
                    || c.dd_stop_ppm > 1_000_000
                    || c.throttle_size_multiplier_ppm > 1_000_000
            })
        {
            return None;
        }
        Some(Self {
            id,
            b0_micros,
            latency_ms,
            card,
            cash: b0_micros,
            pnl: 0,
            peak: b0_micros,
            max_dd: 0,
            counters: Counters::default(),
            status: Status::Running,
            positions: BTreeMap::new(),
            shadows: BTreeMap::new(),
            pending: BTreeMap::new(),
            makers: BTreeMap::new(),
            delayed: BTreeMap::new(),
        })
    }

    pub fn id(&self) -> StrategyId {
        self.id
    }
    pub fn cash_micros(&self) -> i64 {
        self.cash
    }
    pub fn net_pnl_micros(&self) -> i64 {
        self.pnl
    }
    pub fn max_drawdown_ppm(&self) -> u32 {
        self.max_dd
    }
    pub fn counters(&self) -> &Counters {
        &self.counters
    }
    pub fn positions(&self) -> &BTreeMap<WindowId, Position> {
        &self.positions
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn card_missing(&self) -> bool {
        self.card.is_none()
    }

    pub fn recover(&mut self, record: &Record) -> Result<(), RecoveryError> {
        self.fold(record).ok_or(RecoveryError)
    }

    pub fn restart(&mut self, at_ms: u64) -> Record {
        self.clear_orders();
        Record {
            at_ms,
            window: None,
            kind: RecordKind::Status {
                status: self.status,
                reason: "restart_gap",
            },
        }
    }

    fn clear_orders(&mut self) {
        self.pending.clear();
        self.makers.clear();
        self.delayed.clear();
        self.shadows.clear();
    }

    fn emit(
        &mut self,
        ctx: &Ctx,
        out: &mut Vec<Record>,
        window: Option<WindowId>,
        kind: RecordKind,
    ) -> Option<()> {
        let record = Record {
            at_ms: ctx.at_ms(),
            window,
            kind,
        };
        self.fold(&record)?;
        out.push(record);
        Some(())
    }

    pub(crate) fn stop(&mut self, ctx: &Ctx, out: &mut Vec<Record>) {
        if !matches!(self.status, Status::Stopped { .. }) {
            let reason = "invariant";
            self.status = Status::Stopped { reason };
            self.clear_orders();
            out.push(Record {
                at_ms: ctx.at_ms(),
                window: None,
                kind: RecordKind::Status {
                    status: self.status,
                    reason,
                },
            });
        }
    }

    pub(crate) fn next_delayed_ms(&self) -> Option<u64> {
        self.delayed.values().map(|(at, _)| *at).min()
    }

    pub(crate) fn advance(
        &mut self,
        ctx: &Ctx,
        event: &Event,
        spec: &StrategySpec,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if let Event::WindowResolved { window, up_won, .. } = *event {
            if self.pending.remove(&window).is_some() || self.delayed.remove(&window).is_some() {
                self.delayed.remove(&window);
                self.emit(
                    ctx,
                    out,
                    Some(window),
                    RecordKind::NoFill { reason: "resolved" },
                )?;
            }
            self.clear_maker(ctx, window, out)?;
            self.settle(ctx, window, up_won, out)?;
        }
        if matches!(self.status, Status::Stopped { .. }) {
            return Some(());
        }
        self.shadows
            .retain(|token, _| ctx.for_token(*token).is_some());
        self.makers.retain(|id, _| ctx.window(*id).is_some());
        if let Event::FeedGap { gap, .. } = *event {
            self.gap(ctx, gap, out)?;
        }
        if let Event::FeeMismatch {
            window,
            observed_ppm,
            configured_ppm,
            ..
        } = *event
        {
            self.emit(
                ctx,
                out,
                Some(window),
                RecordKind::FeeMismatch {
                    observed_ppm,
                    configured_ppm,
                },
            )?;
        }
        self.expire_pending(ctx, out)?;
        self.advance_makers(ctx, event, out)?;
        if let Event::Book {
            token, ref book, ..
        } = *event
        {
            self.shadows.entry(token).or_default().refresh(book);
            self.snapshot(ctx, token, book, out)?;
        }
        let due: Vec<_> = self
            .delayed
            .iter()
            .filter(|(_, (at, _))| ctx.at_ms() >= *at)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let (at, intent) = self.delayed.remove(&id)?;
            self.enter_taker(ctx, id, spec, intent, at, out)?;
        }
        Some(())
    }

    pub(crate) fn intent(
        &mut self,
        ctx: &Ctx,
        id: WindowId,
        spec: &StrategySpec,
        intent: Intent,
        out: &mut Vec<Record>,
    ) -> Option<()> {
        if matches!(self.status, Status::Stopped { .. }) {
            return Some(());
        }
        let w = *ctx.window(id)?;
        if !spec.assets.contains(&id.asset) || spec.horizon_s != w.len_s {
            return Some(());
        }
        match intent {
            Intent::Quote { .. } | Intent::CancelQuote { .. } if spec.style == Style::Maker => {
                self.quote(ctx, w, intent, out)
            }
            Intent::Take { .. } if spec.style == Style::Take && self.id.0 == "S018" => {
                if !self.positions.contains_key(&id)
                    && !self.pending.contains_key(&id)
                    && !self.delayed.contains_key(&id)
                {
                    self.delayed
                        .insert(id, (ctx.at_ms().checked_add(1000)?, intent));
                }
                Some(())
            }
            Intent::Take { .. } if spec.style == Style::Take => {
                self.enter_taker(ctx, id, spec, intent, ctx.at_ms(), out)
            }
            Intent::Lock { .. } if spec.style == Style::Lock => {
                self.enter_taker(ctx, id, spec, intent, ctx.at_ms(), out)
            }
            _ => None,
        }
    }

    fn gap(&mut self, ctx: &Ctx, gap: Gap, out: &mut Vec<Record>) -> Option<()> {
        for token in ctx.gap_tokens(gap) {
            self.shadows.remove(&token);
            let Some(w) = ctx.for_token(token) else {
                continue;
            };
            if self.pending.remove(&w.id).is_some() || self.delayed.remove(&w.id).is_some() {
                self.delayed.remove(&w.id);
                self.emit(
                    ctx,
                    out,
                    Some(w.id),
                    RecordKind::NoFill { reason: "feed_gap" },
                )?;
            }
            self.clear_maker(ctx, w.id, out)?;
        }
        Some(())
    }

    fn budget(&self) -> Option<i64> {
        let equity = self.b0_micros.checked_add(self.pnl)?.max(0);
        self.throttle_size(equity.checked_div(100)?)
    }

    fn throttle_size(&self, target: i64) -> Option<i64> {
        if self.status != Status::Throttled {
            return Some(target);
        }
        i64::try_from(
            u128::try_from(target)
                .ok()?
                .checked_mul(u128::from(self.card?.throttle_size_multiplier_ppm))?
                .checked_div(1_000_000)?,
        )
        .ok()
    }
}
