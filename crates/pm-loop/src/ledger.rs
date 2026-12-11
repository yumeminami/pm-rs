//! Job: Track settled balances, inflight fills and working orders.
//! Why: Blocking on settlement hides exposure while another quote is priced.
//! Guarantees: Prepared reserves position and cash in both views before send. REST absence is never proof.
//! Execution identity and terminal ownership survive order closure.
//! Failure: Illegal transitions return LoopError::Invalid and leave state unchanged.
//! Rejected: Releasing risk on a cancel request alone.
//! Design: DESIGN.md section 14.4

use crate::error::{LoopError, Result};
use crate::latest::MonoNs;
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use pm_ledger::ExecutionKey;
use pm_types::{notional, InstrumentId, Micros, Price, Qty, RunId, Side};
/// Stable order identity for reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OrderRef {
    /// Order digest.
    pub hash: [u8; 32],
}
/// Settlement progress for a booked execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillStatus {
    /// Execution observed.
    Booked,
    /// Execution included for settlement.
    Included,
    /// Settlement complete.
    Final,
    /// Settlement attempt pending retry.
    Retrying,
    /// Settlement attempt ended in failure.
    Failed,
}
/// Boot identity of the process producing a monotonic timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epoch(pub u64);
/// The clock restarts on reboot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub epoch: Epoch,
    pub at: MonoNs,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liquidity {
    Maker,
    Taker,
}
/// Only a committed preparation proves ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderOrigin {
    JournalProven { run: RunId, prepared_seq: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderPhase {
    /// Committed, possibly in flight, awaiting acknowledgement.
    Prepared,
    Accepted,
    Unknown,
    UnknownHeld,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelState {
    None,
    Wanted,
    Requested(Stamp),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenOrder {
    pub order: OrderRef,
    pub origin: OrderOrigin,
    pub phase: OrderPhase,
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub remaining: Qty,
    pub matched_micros: i64,
    pub cancel: CancelState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerEvent {
    /// Reserve at commit receipt before the send.
    Prepared {
        order: OrderRef,
        run: RunId,
        instrument: InstrumentId,
        side: Side,
        price: Price,
        qty: Qty,
    },
    /// Acknowledged or found live by hash.
    Accepted {
        order: OrderRef,
    },
    /// Proven rejection releases the reservation.
    Rejected {
        order: OrderRef,
    },
    /// Proof that no send occurred releases the reservation.
    ProvenUnsent {
        order: OrderRef,
    },
    Fill {
        key: ExecutionKey,
        order: OrderRef,
        instrument: InstrumentId,
        side: Side,
        status: FillStatus,
        price: Price,
        qty: Qty,
        /// Quote-currency micros (Micros cash units). Positive pays a fee, negative receives a rebate.
        fee_micros: i64,
        liquidity: Liquidity,
    },
    CancelWanted {
        order: OrderRef,
    },
    CancelRequested {
        order: OrderRef,
        at: Stamp,
    },
    CancelConfirmed {
        order: OrderRef,
    },
    Unknown {
        order: OrderRef,
    },
    UnknownHeld {
        order: OrderRef,
    },
}
/// Contiguous ledger ordinal from one. Apply requires seq == applied_seq + 1.
/// A replayed prefix (seq <= applied_seq) returns Applied::Duplicate. A gap returns LoopError::Invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequencedEvent {
    pub seq: u64,
    pub event: LedgerEvent,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bucket {
    pub settled_micros: i64,
    pub inflight_micros: i64,
    pub open_buy_micros: i64,
    pub open_sell_micros: i64,
}
/// One account-level cash pool shared by all instruments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CashBucket {
    pub settled: Micros,
    pub inflight: Micros,
    pub reserved: Micros,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerSnapshot {
    pub buckets: BTreeMap<InstrumentId, Bucket>,
    pub cash: CashBucket,
    pub orders: BTreeMap<OrderRef, OpenOrder>,
    pub applied_seq: u64,
    pub epoch: Epoch,
}
/// Soft release applies only to quote exposure. A cancel from an earlier epoch has
/// unknown age and receives no soft release until a lookup by hash or REST proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZombiePolicy {
    after_ms: u64,
    quote_release_percent: u8,
}
impl ZombiePolicy {
    pub fn new(after_ms: u64, quote_release_percent: u8) -> Result<Self> {
        if after_ms == 0 || quote_release_percent > 100 {
            return Err(LoopError::Invalid("invalid zombie policy"));
        }
        Ok(Self {
            after_ms,
            quote_release_percent,
        })
    }
    pub fn after_ms(&self) -> u64 {
        self.after_ms
    }
    pub fn quote_release_percent(&self) -> u8 {
        self.quote_release_percent
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerConfig {
    pub zombie: ZombiePolicy,
    /// Strategy budget bounding the shared cash pool.
    pub cash_budget: Micros,
}
/// Reservation treatment for an exposure query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposureView {
    /// Apply the policy's soft release.
    Quote,
    /// Hold full reservations until cancellation is confirmed or reconciled.
    Risk,
}
/// Directional exposure bounds in micro-shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exposure {
    /// Maximum long exposure.
    pub worst_long_micros: i64,
    /// Maximum short exposure.
    pub worst_short_micros: i64,
}
/// Effect of applying one event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Event changed ledger state.
    Changed,
    /// Event had already been applied.
    Duplicate,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestOrderStatus {
    Live,
    Matched,
    Canceled,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestOrder {
    pub order: OrderRef,
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub original: Qty,
    pub size_matched_micros: i64,
    pub status: RestOrderStatus,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashLookup {
    Found(RestOrder),
    /// For 404, null, empty, malformed or invalid replies, retain state and query again.
    Inconclusive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestTrade {
    pub key: ExecutionKey,
    pub order: OrderRef,
    pub instrument: InstrumentId,
    pub side: Side,
    pub price: Price,
    pub qty: Qty,
    pub fee_micros: i64,
    pub liquidity: Liquidity,
    pub status: FillStatus,
}
/// Listings lag acceptance. Absence proves nothing. Only Found by hash closes or adopts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestView {
    pub listed: Vec<RestOrder>,
    pub looked_up: Vec<(OrderRef, HashLookup)>,
    pub trades: Vec<RestTrade>,
}
#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq)]
pub enum Drift {
    /// Trigger a lookup without closing the order.
    NotListed(OrderRef),
    MatchedMismatch {
        order: OrderRef,
        local_micros: i64,
        rest_micros: i64,
    },
    FillMissing(ExecutionKey),
    FillStatusChanged(ExecutionKey),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileReport {
    pub drift: Vec<Drift>,
    pub requery: Vec<OrderRef>,
    pub foreign_open: u32,
    pub foreign_trades: u32,
}
/// Reconnect and zombie timeout reconcile immediately. Periodic sweeps run in the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconcileTrigger {
    Periodic,
    Reconnect,
    ZombieTimeout,
    UnknownOrder,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct TerminalOrder {
    instrument: InstrumentId,
    side: Side,
    remaining: i64,
    matched_micros: i64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DualLedger {
    config: LedgerConfig,
    state: LedgerSnapshot,
    terminal: BTreeMap<OrderRef, TerminalOrder>,
    fills: BTreeMap<ExecutionKey, (RestTrade, bool)>, // True for a first sighting after close.,
    foreign_frames: u32,
}
impl DualLedger {
    pub fn new(config: LedgerConfig, epoch: Epoch) -> Result<Self> {
        if config.cash_budget.micros() < 0 {
            return Err(LoopError::Invalid("negative cash budget"));
        }
        let zero = Micros::new(0);
        Ok(Self {
            config,
            terminal: BTreeMap::new(),
            fills: BTreeMap::new(),
            foreign_frames: 0,
            state: LedgerSnapshot {
                buckets: BTreeMap::new(),
                cash: CashBucket {
                    settled: zero,
                    inflight: zero,
                    reserved: zero,
                },
                orders: BTreeMap::new(),
                applied_seq: 0,
                epoch,
            },
        })
    }
    pub fn apply(&mut self, frame: SequencedEvent) -> Result<Applied> {
        if frame.seq <= self.state.applied_seq {
            return Ok(Applied::Duplicate);
        }
        if self.state.applied_seq.checked_add(1) != Some(frame.seq) {
            return Err(LoopError::Invalid("ordinal gap"));
        }
        let mut next = self.clone();
        let result = next.observe(frame)?;
        next.state.applied_seq = frame.seq;
        *self = next;
        Ok(result)
    }
    fn observe(&mut self, frame: SequencedEvent) -> Result<Applied> {
        use LedgerEvent::*;
        match frame.event {
            Prepared {
                order,
                run,
                instrument,
                side,
                price,
                qty,
            } => {
                if self.owned(order) || !(1..=9999).contains(&price.pips()) {
                    return Err(INVALID);
                }
                let entry = OpenOrder {
                    order,
                    origin: OrderOrigin::JournalProven {
                        run,
                        prepared_seq: frame.seq,
                    },
                    instrument,
                    side,
                    price,
                    remaining: qty,
                    matched_micros: 0,
                    cancel: CancelState::None,
                    phase: OrderPhase::Prepared,
                };
                self.reserve(entry, qty.micros())?;
                self.state.orders.insert(order, entry);
            }
            Fill {
                key,
                order,
                instrument,
                side,
                status,
                price,
                qty,
                fee_micros,
                liquidity,
            } => {
                return self.fill(RestTrade {
                    key,
                    order,
                    instrument,
                    side,
                    status,
                    price,
                    qty,
                    fee_micros,
                    liquidity,
                })
            }
            event => self.transition(event)?,
        }
        Ok(Applied::Changed)
    }
    fn transition(&mut self, event: LedgerEvent) -> Result<()> {
        use LedgerEvent::*;
        use OrderPhase as P;
        let (Accepted { order }
        | Rejected { order }
        | ProvenUnsent { order }
        | Unknown { order }
        | UnknownHeld { order }
        | CancelWanted { order }
        | CancelRequested { order, .. }
        | CancelConfirmed { order }) = event
        else {
            return Err(INVALID);
        };
        let entry = self.state.orders.get_mut(&order).ok_or(INVALID)?;
        match (entry.phase, event) {
            (P::Prepared | P::Unknown | P::UnknownHeld, Accepted { .. }) => {
                entry.phase = P::Accepted
            }
            (P::Prepared | P::Unknown | P::UnknownHeld, Rejected { .. })
            | (P::Prepared, ProvenUnsent { .. })
            | (P::Accepted | P::Unknown | P::UnknownHeld, CancelConfirmed { .. }) => {
                return self.close(order, false)
            }
            (P::Prepared, Unknown { .. }) => entry.phase = P::Unknown,
            (P::Unknown, UnknownHeld { .. }) => entry.phase = P::UnknownHeld,
            (P::Accepted, CancelWanted { .. }) if entry.cancel == CancelState::None => {
                entry.cancel = CancelState::Wanted
            }
            (P::Accepted, CancelRequested { at, .. })
                if !matches!(entry.cancel, CancelState::Requested(_)) =>
            {
                entry.cancel = CancelState::Requested(at)
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
    fn owned(&self, order: OrderRef) -> bool {
        self.state.orders.contains_key(&order) || self.terminal.contains_key(&order)
    }
    fn close(&mut self, order: OrderRef, fully_matched: bool) -> Result<()> {
        let entry = self.state.orders.remove(&order).ok_or(INVALID)?;
        self.reserve(entry, neg(entry.remaining.micros())?)?;
        self.terminal.insert(
            order,
            TerminalOrder {
                instrument: entry.instrument,
                side: entry.side,
                remaining: if fully_matched {
                    0
                } else {
                    entry.remaining.micros()
                },
                matched_micros: entry.matched_micros,
            },
        );
        Ok(())
    }
    fn reserve(&mut self, entry: OpenOrder, delta: i64) -> Result<()> {
        let bucket = self.state.buckets.entry(entry.instrument).or_default();
        let amount = match entry.side {
            Side::Buy => {
                let cost = notional(
                    entry.price,
                    Qty::new(delta.checked_abs().ok_or(LoopError::Overflow)?)?,
                )?
                .micros();
                let cash = &mut self.state.cash.reserved;
                *cash = Micros::new(add(
                    cash.micros(),
                    if delta < 0 { neg(cost)? } else { cost },
                )?);
                &mut bucket.open_buy_micros
            }
            Side::Sell => &mut bucket.open_sell_micros,
        };
        *amount = add(*amount, delta)?;
        Ok(())
    }
    fn fill(&mut self, trade: RestTrade) -> Result<Applied> {
        let late = if let Some((previous, late)) = self.fills.get(&trade.key) {
            if (RestTrade {
                status: trade.status,
                ..*previous
            }) != trade
            {
                return Err(INVALID);
            }
            if previous.status == trade.status {
                return Ok(Applied::Duplicate);
            }
            if !pending(previous.status) || trade.status == FillStatus::Booked {
                return Err(INVALID);
            }
            *late
        } else {
            if !self.owned(trade.order) {
                self.foreign_frames = self
                    .foreign_frames
                    .checked_add(1)
                    .ok_or(LoopError::Overflow)?;
                return Ok(Applied::Changed);
            }
            let late = self.book(trade)?;
            self.transfer(trade, false, false)?;
            late
        };
        if !pending(trade.status) {
            self.transfer(trade, false, true)?;
            if trade.status == FillStatus::Final {
                self.transfer(trade, true, false)?;
            } else if late {
                let entry = self.terminal.get_mut(&trade.order).ok_or(INVALID)?;
                entry.remaining = add(entry.remaining, trade.qty.micros())?;
                entry.matched_micros = sub(entry.matched_micros, trade.qty.micros())?;
            } else if let Some(entry) = self.state.orders.get_mut(&trade.order) {
                entry.remaining = Qty::new(add(entry.remaining.micros(), trade.qty.micros())?)?;
                entry.matched_micros = sub(entry.matched_micros, trade.qty.micros())?;
                let entry = *entry;
                self.reserve(entry, trade.qty.micros())?;
            }
        }
        self.fills.insert(trade.key, (trade, late));
        Ok(Applied::Changed)
    }
    fn book(&mut self, trade: RestTrade) -> Result<bool> {
        if let Some(entry) = self.terminal.get_mut(&trade.order) {
            if entry.instrument != trade.instrument
                || entry.side != trade.side
                || trade.qty.micros() > entry.remaining
            {
                return Err(INVALID);
            }
            entry.remaining = sub(entry.remaining, trade.qty.micros())?;
            entry.matched_micros = add(entry.matched_micros, trade.qty.micros())?;
            return Ok(true);
        }
        let entry = self.state.orders.get_mut(&trade.order).ok_or(INVALID)?;
        let remaining = sub(entry.remaining.micros(), trade.qty.micros())?;
        if entry.instrument != trade.instrument || entry.side != trade.side || remaining < 0 {
            return Err(INVALID);
        }
        entry.phase = OrderPhase::Accepted;
        entry.matched_micros = add(entry.matched_micros, trade.qty.micros())?;
        if remaining == 0 {
            self.close(trade.order, true)?;
            return Ok(false);
        }
        entry.remaining = Qty::new(remaining)?;
        let entry = *entry;
        self.reserve(entry, neg(trade.qty.micros())?)?;
        Ok(false)
    }
    fn transfer(&mut self, trade: RestTrade, settled: bool, reverse: bool) -> Result<()> {
        let bucket = self
            .state
            .buckets
            .get_mut(&trade.instrument)
            .ok_or(INVALID)?;
        let (shares, cash) = if settled {
            (&mut bucket.settled_micros, &mut self.state.cash.settled)
        } else {
            (&mut bucket.inflight_micros, &mut self.state.cash.inflight)
        };
        let qty = trade.qty.micros();
        let qty = if trade.side == Side::Buy {
            qty
        } else {
            neg(qty)?
        };
        let effect = cash_effect(trade)?;
        *shares = if reverse {
            sub(*shares, qty)?
        } else {
            add(*shares, qty)?
        };
        *cash = Micros::new(if reverse {
            sub(cash.micros(), effect)?
        } else {
            add(cash.micros(), effect)?
        });
        Ok(())
    }
    fn due(&self, entry: &OpenOrder, now: MonoNs) -> bool {
        let CancelState::Requested(stamp) = entry.cancel else {
            return false;
        };
        stamp.epoch == self.state.epoch
            && now
                .0
                .checked_sub(stamp.at.0)
                .is_some_and(|age| age / 1_000_000 >= self.config.zombie.after_ms)
    }
    fn release(&self, entry: &OpenOrder, view: ExposureView, now: MonoNs) -> Result<i64> {
        if view == ExposureView::Risk || !self.due(entry, now) {
            return Ok(0);
        }
        let scaled = i128::from(entry.remaining.micros())
            .checked_mul(i128::from(self.config.zombie.quote_release_percent))
            .ok_or(LoopError::Overflow)?;
        i64::try_from(scaled / 100).map_err(|_| LoopError::Overflow)
    }
    pub fn exposure(
        &self,
        instrument: InstrumentId,
        view: ExposureView,
        now: MonoNs,
    ) -> Result<Exposure> {
        let Some(bucket) = self.state.buckets.get(&instrument) else {
            return Ok(Exposure {
                worst_long_micros: 0,
                worst_short_micros: 0,
            });
        };
        let mut buys = bucket.open_buy_micros;
        let mut sells = bucket.open_sell_micros;
        if view == ExposureView::Quote {
            for entry in self
                .state
                .orders
                .values()
                .filter(|e| e.instrument == instrument)
            {
                let hold = if entry.side == Side::Buy {
                    &mut buys
                } else {
                    &mut sells
                };
                *hold = sub(*hold, self.release(entry, view, now)?)?;
            }
        }
        let effective = add(bucket.settled_micros, bucket.inflight_micros)?;
        Ok(Exposure {
            worst_long_micros: add(effective, buys)?,
            worst_short_micros: sub(effective, sells)?,
        })
    }
    pub fn tick_zombies(&mut self, now: MonoNs) -> Result<Vec<OrderRef>> {
        Ok(self
            .state
            .orders
            .values()
            .filter(|e| self.due(e, now))
            .map(|e| e.order)
            .collect())
    }
    pub fn reconcile(&mut self, rest: &RestView) -> Result<ReconcileReport> {
        let mut next = self.clone();
        let mut drift = BTreeSet::new();
        let mut queries = BTreeSet::new();
        let mut foreign = BTreeSet::new();
        let listed: BTreeSet<_> = rest.listed.iter().map(|e| e.order).collect();
        for order in self.state.orders.keys().filter(|o| !listed.contains(o)) {
            drift.insert(Drift::NotListed(*order));
            queries.insert(*order);
        }
        for row in &rest.listed {
            if let Some(entry) = self.state.orders.get(&row.order) {
                mismatch(*entry, *row, &mut drift);
            } else if !self.owned(row.order) {
                foreign.insert(row.order);
            }
        }
        let mut foreign_keys = BTreeSet::new();
        for trade in &rest.trades {
            if !next.owned(trade.order) && !next.fills.contains_key(&trade.key) {
                foreign_keys.insert(trade.key);
                continue;
            }
            let missing = !next.fills.contains_key(&trade.key);
            if next.fill(*trade)? == Applied::Changed {
                drift.insert(if missing {
                    Drift::FillMissing(trade.key)
                } else {
                    Drift::FillStatusChanged(trade.key)
                });
            }
        }
        let foreign_trades = next
            .foreign_frames
            .checked_add(u32::try_from(foreign_keys.len()).map_err(|_| LoopError::Overflow)?)
            .ok_or(LoopError::Overflow)?;
        next.foreign_frames = 0;
        for &(order, lookup) in &rest.looked_up {
            if next.state.orders.contains_key(&order) {
                next.lookup(order, lookup, &mut drift, &mut queries)?;
            } else if !next.owned(order) && matches!(lookup, HashLookup::Found(_)) {
                foreign.insert(order);
            }
        }
        let foreign_open = u32::try_from(foreign.len()).map_err(|_| LoopError::Overflow)?;
        *self = next;
        Ok(ReconcileReport {
            drift: drift.into_iter().collect(),
            requery: queries.into_iter().collect(),
            foreign_open,
            foreign_trades,
        })
    }
    fn lookup(
        &mut self,
        order: OrderRef,
        lookup: HashLookup,
        drift: &mut BTreeSet<Drift>,
        queries: &mut BTreeSet<OrderRef>,
    ) -> Result<()> {
        let entry = *self.state.orders.get(&order).ok_or(INVALID)?;
        let HashLookup::Found(row) = lookup else {
            queries.insert(order);
            return Ok(());
        };
        if row.order != order
            || row.instrument != entry.instrument
            || row.side != entry.side
            || row.price != entry.price
            || row.original.micros() != add(entry.remaining.micros(), entry.matched_micros)?
        {
            queries.insert(order);
            return Ok(());
        }
        let disagreement = mismatch(entry, row, drift);
        match row.status {
            RestOrderStatus::Live => {
                self.state.orders.get_mut(&order).ok_or(INVALID)?.phase = OrderPhase::Accepted
            }
            RestOrderStatus::Matched
                if !disagreement && row.size_matched_micros == row.original.micros() =>
            {
                self.close(order, false)?;
                queries.remove(&order);
            }
            RestOrderStatus::Canceled if !disagreement => self.close(order, false)?,
            _ => {
                queries.insert(order);
            }
        }
        Ok(())
    }
    pub fn snapshot(&self) -> Result<LedgerSnapshot> {
        Ok(self.state.clone())
    }
    pub fn begin_epoch(&mut self, epoch: Epoch) -> Result<()> {
        self.state.epoch = epoch;
        Ok(())
    }

    /// Signed budget remaining after working buys and pending buy executions, including fees.
    pub fn cash_headroom(&self, view: ExposureView, now: MonoNs) -> Result<Micros> {
        let mut available = i128::from(self.config.cash_budget.micros())
            .checked_sub(i128::from(self.state.cash.reserved.micros()))
            .ok_or(LoopError::Overflow)?;
        if view == ExposureView::Quote {
            for entry in self.state.orders.values().filter(|e| e.side == Side::Buy) {
                let release = self.release(entry, view, now)?;
                let credit = i128::from(release)
                    .checked_mul(i128::from(entry.price.pips()))
                    .ok_or(LoopError::Overflow)?
                    / 10_000;
                available = available.checked_add(credit).ok_or(LoopError::Overflow)?;
            }
        }
        for trade in self
            .fills
            .values()
            .map(|(trade, _)| trade)
            .filter(|t| t.side == Side::Buy && pending(t.status))
        {
            available = available
                .checked_add(i128::from(cash_effect(*trade)?))
                .ok_or(LoopError::Overflow)?;
        }
        Ok(Micros::new(
            i64::try_from(available).map_err(|_| LoopError::Overflow)?,
        ))
    }
    pub fn risk_blocked(&self, instrument: InstrumentId, side: Side) -> Result<bool> {
        Ok(self
            .state
            .orders
            .values()
            .any(|e| e.instrument == instrument && e.side == side && unresolved(e)))
    }
    pub fn unknown_orders(&self) -> Result<Vec<OrderRef>> {
        Ok(self
            .state
            .orders
            .values()
            .filter(|e| unresolved(e))
            .map(|e| e.order)
            .collect())
    }
}
const INVALID: LoopError = LoopError::Invalid("invalid order or fill transition");
fn pending(status: FillStatus) -> bool {
    matches!(
        status,
        FillStatus::Booked | FillStatus::Included | FillStatus::Retrying
    )
}
fn unresolved(entry: &OpenOrder) -> bool {
    matches!(entry.phase, OrderPhase::Unknown | OrderPhase::UnknownHeld)
}
fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).ok_or(LoopError::Overflow)
}
fn sub(a: i64, b: i64) -> Result<i64> {
    a.checked_sub(b).ok_or(LoopError::Overflow)
}
fn neg(a: i64) -> Result<i64> {
    a.checked_neg().ok_or(LoopError::Overflow)
}
fn cash_effect(trade: RestTrade) -> Result<i64> {
    let value = notional(trade.price, trade.qty)?.micros();
    sub(
        if trade.side == Side::Buy {
            neg(value)?
        } else {
            value
        },
        trade.fee_micros,
    )
}
fn mismatch(entry: OpenOrder, row: RestOrder, drift: &mut BTreeSet<Drift>) -> bool {
    if row.size_matched_micros == entry.matched_micros {
        return false;
    }
    drift.insert(Drift::MatchedMismatch {
        order: entry.order,
        local_micros: entry.matched_micros,
        rest_micros: row.size_matched_micros,
    });
    true
}
