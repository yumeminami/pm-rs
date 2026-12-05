//! Own isolated balances, positions and execution state. The live path applies
//! the same durable facts as recovery. Arithmetic or invalid transitions stop
//! this account. Rejected: cross-account risk or settlement inference.
use crate::{book::ShadowDepth, event::*, market::Ctx, strategy::*};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

mod evidence;
mod guards;
mod maker;
mod record;
mod taker;
pub use record::{
    BookEvidence, Counters, DecisionEvidence, OrderEvidence, Position, Record, RecordKind,
    RecoveryError, Status,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RiskCard {
    pub dd_exempt: bool,
    pub paper_stop_ppm: Option<u32>,
    pub dd_throttle_ppm: u32,
    pub throttle_size_multiplier_ppm: u32,
    pub dd_stop_ppm: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum AccountVariant {
    #[default]
    Primary,
    L500,
    L2000,
    Depth50,
    MakerS1Optimistic,
    MakerS2Queue150,
    MakerS3L2000,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Registration {
    pub card_hash: [u8; 32],
    pub registered_at_ms: u64,
    pub seq: u64,
}

pub struct Account {
    id: StrategyId,
    b0_micros: i64,
    latency_ms: u64,
    pub variant: AccountVariant,
    pub registered: Option<Registration>,
    pub runtime_sha: Option<&'static str>,
    depth_fraction_ppm: i64,
    fee_expectations: BTreeMap<(Asset, u32), FeeSchedule>,
    fee_blocked: BTreeSet<(Asset, u32)>,
    registry_refused: BTreeSet<WindowId>,
    attempts: BTreeMap<WindowId, u32>,
    projections: BTreeMap<WindowId, i64>,
    catchups: BTreeMap<WindowId, evidence::Catchup>,
    card: Option<RiskCard>,
    cash: i64,
    pnl: i64,
    peak: i64,
    max_dd: u32,
    counters: Counters,
    status: Status,
    positions: BTreeMap<WindowId, Position>,
    shadows: BTreeMap<OutcomeId, ShadowDepth>,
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
                    || c.paper_stop_ppm
                        .is_some_and(|stop| !c.dd_exempt || stop == 0 || stop > 1_000_000)
                    || c.throttle_size_multiplier_ppm > 1_000_000
            })
        {
            return None;
        }
        Some(Self {
            id,
            b0_micros,
            latency_ms,
            variant: AccountVariant::Primary,
            registered: None,
            runtime_sha: None,
            depth_fraction_ppm: 1_000_000,
            fee_expectations: BTreeMap::new(),
            fee_blocked: BTreeSet::new(),
            registry_refused: BTreeSet::new(),
            attempts: BTreeMap::new(),
            projections: BTreeMap::new(),
            catchups: BTreeMap::new(),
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

    pub fn expect_fee(&mut self, asset: Asset, len_s: u32, fee: FeeSchedule) {
        self.fee_expectations.insert((asset, len_s), fee);
    }

    pub(crate) fn set_registration(&mut self, registration: Option<Registration>) {
        if self.registered != registration {
            self.registered = registration;
            self.clear_orders();
        }
    }

    pub fn latency_ms(&self) -> u64 {
        self.latency_ms
    }

    pub fn depth_fraction_ppm(&self) -> i64 {
        self.depth_fraction_ppm
    }

    pub(crate) fn shadow(&self, variant: AccountVariant) -> Option<Self> {
        let latency = match variant {
            AccountVariant::L500 => 500,
            AccountVariant::L2000 | AccountVariant::MakerS3L2000 => 2000,
            _ => self.latency_ms,
        };
        let mut shadow = Self::new(self.id, self.b0_micros, latency, self.card)?;
        shadow.variant = variant;
        shadow.registered = self.registered;
        shadow.runtime_sha = self.runtime_sha;
        shadow.fee_expectations.clone_from(&self.fee_expectations);
        if variant == AccountVariant::Depth50 {
            shadow.depth_fraction_ppm = 500_000;
        }
        Some(shadow)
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

    pub fn fee_blocked(&self, asset: Asset, horizon_s: u32) -> bool {
        self.fee_blocked.contains(&(asset, horizon_s))
    }

    pub fn recover(&mut self, record: &Record) -> Result<(), RecoveryError> {
        if record.strategy_id != self.id || record.variant != self.variant {
            return Err(RecoveryError);
        }
        self.prune_attempts(record.at_ms);
        self.fold(record).ok_or(RecoveryError)
    }

    pub fn restart(&mut self, at_ms: u64) -> Record {
        self.clear_orders();
        Record {
            variant: self.variant,
            strategy_id: self.id,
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
            variant: self.variant,
            strategy_id: self.id,
            at_ms: ctx.at_ms(),
            window,
            kind,
        };
        self.fold(&record)?;
        out.push(record);
        Some(())
    }

    pub(crate) fn stop(&mut self, ctx: &Ctx, out: &mut Vec<Record>) {
        if !matches!(self.status, Status::Stopped { .. } | Status::InvalidBug) {
            let reason = "invariant";
            self.status = Status::Stopped { reason };
            self.clear_orders();
            out.push(Record {
                variant: self.variant,
                strategy_id: self.id,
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
        self.delayed
            .values()
            .map(|(at, _)| *at)
            .chain(self.pending.values().map(|p| p.ready))
            .chain(self.makers.values().filter_map(maker::Maker::next_ms))
            .min()
    }

    fn prune_attempts(&mut self, now_ms: u64) {
        self.attempts.retain(|id, _| {
            let end_s = id.t0_s.saturating_add(u64::from(id.len_s));
            (now_ms / 1000).saturating_sub(end_s) <= 21_600
        });
    }

    pub(crate) fn advance(
        &mut self,
        ctx: &Ctx,
        event: &Event,
        spec: &StrategySpec,
        input_tick: bool,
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
        if self.status.entries_halted() {
            return Some(());
        }
        self.shadows
            .retain(|token, _| ctx.for_token(*token).is_some());
        self.makers.retain(|id, _| ctx.window(*id).is_some());
        self.prune_attempts(ctx.at_ms());
        self.registry_refused.retain(|id| ctx.window(*id).is_some());
        self.catchups.retain(|id, _| ctx.window(*id).is_some());
        self.projections.retain(|id, _| ctx.window(*id).is_some());
        if let Event::FeedGap { gap, .. } = *event {
            self.gap(ctx, gap, out)?;
        }
        self.audit_data(ctx, event, spec, out)?;
        self.audit_signal(ctx, event, out)?;
        if let Event::Book {
            token, ref book, ..
        } = *event
        {
            self.shadows
                .entry(token)
                .or_insert_with(|| ShadowDepth::new(self.depth_fraction_ppm))
                .refresh(book);
        }
        if matches!(event, Event::Tick { .. }) {
            self.execute_due(ctx, out)?;
        }
        self.advance_makers(ctx, event, input_tick, out)?;
        let due: Vec<_> = self
            .delayed
            .iter()
            .filter(|(_, (at, _))| ctx.at_ms() >= *at)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let (_, intent) = self.delayed.remove(&id)?;
            self.enter_taker(ctx, id, spec, intent, out)?;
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
        if self.status.entries_halted() {
            return Some(());
        }
        let w = *ctx.window(id)?;
        if !spec.assets.contains(&id.asset) || spec.horizon_s != w.len_s {
            return Some(());
        }
        if !matches!(intent, Intent::CancelQuote { .. })
            && self
                .registered
                .is_none_or(|r| r.registered_at_ms > ctx.at_ms())
        {
            if !self.registry_refused.contains(&id) {
                self.decision(ctx, w, intent, record::OrderEvidence::default(), out)?;
                self.orders_allowed(ctx, w, out)?;
            }
            return Some(());
        }
        match intent {
            Intent::CancelQuote { .. } if spec.style == Style::Maker => {
                self.quote(ctx, w, intent, out)
            }
            Intent::Quote { .. } | Intent::MakerSingle { .. } | Intent::MakerPair { .. }
                if spec.style == Style::Maker =>
            {
                if !self.orders_allowed(ctx, w, out)? {
                    return Some(());
                }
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
                self.enter_taker(ctx, id, spec, intent, out)
            }
            Intent::Lock { .. } if spec.style == Style::Lock => {
                self.enter_taker(ctx, id, spec, intent, out)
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
        self.throttle_size(self.raw_budget()?)
    }

    fn raw_budget(&self) -> Option<i64> {
        self.b0_micros
            .checked_add(self.pnl)?
            .max(0)
            .checked_div(100)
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
