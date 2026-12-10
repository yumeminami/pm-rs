//! One authoritative cash asset and separate instrument inventories.
//! Reuse Trade's settlement algebra; bind identity and commit all changes atomically.
//! Default capacity bounds never evict evidence. Opt-in retirement requires an
//! owner with durable identity lookup; see docs/PAIRED_MARKET_ARCHIVE_DESIGN.md.
use super::{
    Asset, Effect, Evidence, Execution, Settlement, SettlementError, SettlementLedger, Trade,
};
use crate::ExecutionKey;
use alloc::{collections::BTreeMap, vec::Vec};
use pm_types::{InstrumentId, IntentId, Micros, TypesError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortfolioError {
    Amount(TypesError),
    Settlement(SettlementError),
    UnknownInstrument,
    ChangedInstrument,
    DuplicateInstrument,
    Capacity,
    Unsettled,
    ClosedInstrument,
    ChangedPayout,
    HistoricalExecution,
}
impl From<TypesError> for PortfolioError {
    fn from(value: TypesError) -> Self {
        Self::Amount(value)
    }
}
impl From<SettlementError> for PortfolioError {
    fn from(value: SettlementError) -> Self {
        Self::Settlement(value)
    }
}
type Result<T> = core::result::Result<T, PortfolioError>;
/// Terminal inventory conversion. Amounts are micro-units; payout is cash per share.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct Redemption {
    pub payout_micros: i64,
    pub shares_micros: i64,
    pub cash_micros: i64,
}
#[derive(Clone, Copy)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
enum Closure {
    Payout(Redemption),
    Converted,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct PortfolioTrade {
    instrument: InstrumentId,
    trade: Trade,
}
/// Complete retired evidence. The caller must durably retain these identities,
/// finalities and amounts before publishing removal from its working set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortfolioArchive {
    pub inventories: Vec<(InstrumentId, Redemption, Micros)>,
    pub trades: Vec<(ExecutionKey, PortfolioTrade)>,
}
impl PortfolioTrade {
    pub fn instrument(&self) -> InstrumentId {
        self.instrument
    }
    pub fn trade(&self) -> &Trade {
        &self.trade
    }
}
/// A checked projection, not a commit token. Observation revalidates against the
/// current book; callers cannot apply a stale cash/inventory snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionChange {
    revision: u64,
    order: IntentId,
    before: Option<Settlement>,
    row: PortfolioTrade,
    ledger: SettlementLedger,
    effect: Effect,
}
impl ExecutionChange {
    pub fn revision(self) -> u64 {
        self.revision
    }
    pub fn order(self) -> IntentId {
        self.order
    }
    pub fn instrument(self) -> InstrumentId {
        self.row.instrument
    }
    pub fn execution(self) -> Execution {
        self.row.trade.execution()
    }
    pub fn before(self) -> Option<Settlement> {
        self.before
    }
    pub fn state(self) -> Option<Settlement> {
        self.row.trade.state()
    }
    pub fn is_new(self) -> bool {
        self.before.is_none()
    }
    pub fn reversed(self) -> bool {
        self.state() == Some(Settlement::Reversed) && self.before != Some(Settlement::Reversed)
    }
    pub fn ledger(self) -> SettlementLedger {
        self.ledger
    }
    pub fn effect(self) -> Effect {
        self.effect
    }
}
#[derive(Clone)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct PortfolioBook {
    execution_revision: u64,
    inventory_revisions: BTreeMap<InstrumentId, u64>,
    cash: Asset,
    inventories: BTreeMap<InstrumentId, Asset>,
    trades: BTreeMap<ExecutionKey, PortfolioTrade>,
    historical: Option<(ExecutionKey, PortfolioTrade)>,
    historical_inventory: Option<(InstrumentId, Asset)>,
    redemptions: BTreeMap<InstrumentId, Closure>,
    instrument_capacity: usize,
    execution_capacity: usize,
}
impl PortfolioBook {
    pub fn new(
        cash: Micros,
        opening: &[(InstrumentId, Micros)],
        instrument_capacity: usize,
        execution_capacity: usize,
    ) -> Result<Self> {
        if instrument_capacity == 0
            || execution_capacity == 0
            || opening.len() > instrument_capacity
        {
            return Err(PortfolioError::Capacity);
        }
        let cash = SettlementLedger::new(cash, Micros::new(0))?.cash;
        let mut inventories = BTreeMap::new();
        for &(instrument, shares) in opening {
            let inventory = SettlementLedger::new(Micros::new(0), shares)?.shares;
            if inventories.insert(instrument, inventory).is_some() {
                return Err(PortfolioError::DuplicateInstrument);
            }
        }
        Ok(Self {
            execution_revision: 0,
            inventory_revisions: BTreeMap::new(),
            cash,
            inventories,
            trades: BTreeMap::new(),
            historical: None,
            historical_inventory: None,
            redemptions: BTreeMap::new(),
            instrument_capacity,
            execution_capacity,
        })
    }
    /// Register a newly discovered instrument; never reset a resident inventory.
    /// Callers using retirement must also check their durable historical index.
    pub fn register(&mut self, instrument: InstrumentId) -> Result<()> {
        self.check_detached()?;
        if self.inventories.contains_key(&instrument) {
            return Err(PortfolioError::DuplicateInstrument);
        }
        if self.inventories.len() >= self.instrument_capacity {
            return Err(PortfolioError::Capacity);
        }
        self.inventories.insert(instrument, Asset::default());
        Ok(())
    }
    pub fn cash(&self) -> core::result::Result<Micros, TypesError> {
        self.cash.exposure().map(Micros::new)
    }
    pub fn available_cash(&self) -> core::result::Result<Micros, TypesError> {
        self.cash.available().map(Micros::new)
    }
    pub fn settled_cash(&self) -> Micros {
        Micros::new(self.cash.settled)
    }
    /// Apply an externally journalled cash credit outside order settlement.
    pub fn credit_cash(&mut self, amount: Micros) -> Result<()> {
        self.check_detached()?;
        if amount.micros() <= 0 {
            return Err(PortfolioError::Amount(TypesError::OutOfRange));
        }
        let settled = self
            .cash
            .settled
            .checked_add(amount.micros())
            .ok_or(TypesError::Overflow)?;
        let revision = self
            .execution_revision
            .checked_add(1)
            .ok_or(TypesError::Overflow)?;
        self.cash.settled = settled;
        self.execution_revision = revision;
        Ok(())
    }
    pub fn cash_fees(&self) -> Micros {
        Micros::new(self.cash.fees)
    }
    /// Read-only view: its cash is the same account cash for every instrument.
    pub fn ledger(&self, instrument: InstrumentId) -> Result<SettlementLedger> {
        Ok(SettlementLedger {
            cash: self.cash,
            shares: *self
                .inventories
                .get(&instrument)
                .or_else(|| {
                    self.historical_inventory
                        .as_ref()
                        .filter(|(id, _)| *id == instrument)
                        .map(|(_, asset)| asset)
                })
                .ok_or(PortfolioError::UnknownInstrument)?,
        })
    }
    /// Version of economic fills/reversals for this resident instrument.
    /// Duplicate status and unrelated instrument updates leave it unchanged.
    pub fn inventory_revision(&self, instrument: InstrumentId) -> u64 {
        self.inventory_revisions
            .get(&instrument)
            .copied()
            .unwrap_or(0)
    }
    pub fn instruments(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.inventories.keys().copied()
    }
    pub fn closed(&self, instrument: InstrumentId) -> bool {
        self.redemptions.contains_key(&instrument)
            || self
                .historical_inventory
                .is_some_and(|(id, _)| id == instrument)
    }
    pub fn converted(&self, instrument: InstrumentId) -> bool {
        matches!(self.redemptions.get(&instrument), Some(Closure::Converted))
    }
    pub fn trade(&self, key: &ExecutionKey) -> Option<&PortfolioTrade> {
        self.trades.get(key).or_else(|| {
            self.historical
                .as_ref()
                .filter(|(id, _)| id == key)
                .map(|(_, row)| row)
        })
    }
    pub fn trades(&self) -> impl Iterator<Item = (&ExecutionKey, &PortfolioTrade)> {
        self.trades.iter()
    }
    pub fn len(&self) -> usize {
        self.trades.len()
    }
    pub fn is_empty(&self) -> bool {
        self.trades.is_empty()
    }
    /// Internal overlay only; len/trades continue to describe the resident set.
    pub fn historical_attached(&self) -> Option<ExecutionKey> {
        self.historical.map(|(key, _)| key)
    }
    fn check_detached(&self) -> Result<()> {
        if self.historical.is_some() || self.historical_inventory.is_some() {
            return Err(PortfolioError::HistoricalExecution);
        }
        Ok(())
    }
    /// Remove only empty assets with no resident executions. The journal owner
    /// must prove closure and retain identities; this never changes shared cash.
    pub fn retire_empty(
        &mut self,
        instruments: &[InstrumentId],
    ) -> Result<Vec<(InstrumentId, Micros)>> {
        self.check_detached()?;
        if instruments.is_empty() || instruments.len() > self.inventories.len() {
            return Err(PortfolioError::UnknownInstrument);
        }
        let mut rows = Vec::new();
        for &id in instruments {
            if rows.iter().any(|(old, _)| *old == id) {
                return Err(PortfolioError::DuplicateInstrument);
            }
            let shares = self.ledger(id)?.shares;
            if shares.settled != 0
                || shares.debit != 0
                || shares.credit != 0
                || self.trades.values().any(|row| row.instrument == id)
            {
                return Err(PortfolioError::Unsettled);
            }
            rows.push((id, Micros::new(shares.fees)));
        }
        for &id in instruments {
            self.inventories.remove(&id);
            self.inventory_revisions.remove(&id);
            self.redemptions.remove(&id);
        }
        Ok(rows)
    }
    pub fn inventory_attached(&self) -> Option<InstrumentId> {
        self.historical_inventory.map(|(id, _)| id)
    }
    /// One journal-verified empty closed asset, excluded from resident capacity.
    /// No qualification or new-execution authority accompanies this overlay.
    pub fn attach_inventory(&mut self, instrument: InstrumentId, fees: Micros) -> Result<()> {
        self.check_detached()?;
        if self.inventories.contains_key(&instrument) || fees.micros() < 0 {
            return Err(PortfolioError::DuplicateInstrument);
        }
        self.historical_inventory = Some((
            instrument,
            Asset {
                fees: fees.micros(),
                ..Asset::default()
            },
        ));
        Ok(())
    }
    pub fn detach_inventory(&mut self, instrument: InstrumentId, fees: Micros) -> Result<()> {
        if self.historical.is_some()
            || self.historical_inventory
                != Some((
                    instrument,
                    Asset {
                        fees: fees.micros(),
                        ..Asset::default()
                    },
                ))
        {
            return Err(PortfolioError::HistoricalExecution);
        }
        self.historical_inventory = None;
        Ok(())
    }
    /// Keep aggregate money/revision unchanged. The journal owner must retain
    /// the returned identity and terminal terms before publishing this removal.
    pub fn retire_terminal(&mut self, key: &ExecutionKey) -> Result<PortfolioTrade> {
        self.check_detached()?;
        let row = *self
            .trades
            .get(key)
            .ok_or(PortfolioError::HistoricalExecution)?;
        if !matches!(
            row.trade.state(),
            Some(Settlement::Final | Settlement::Reversed)
        ) {
            return Err(PortfolioError::Unsettled);
        }
        self.trades.remove(key);
        Ok(row)
    }
    /// The owner proves this exact key/row was retired and its money is already
    /// booked. Restore one terminal identity without booking or consuming a slot.
    /// Only this key may be observed until detach; this is never new-fill capacity.
    pub fn attach_terminal(
        &mut self,
        key: ExecutionKey,
        instrument: InstrumentId,
        execution: Execution,
        state: Settlement,
    ) -> Result<()> {
        if self.historical.is_some()
            || self
                .historical_inventory
                .is_some_and(|(id, _)| id != instrument)
        {
            return Err(PortfolioError::HistoricalExecution);
        }
        if self.trades.contains_key(&key) {
            return Err(PortfolioError::HistoricalExecution);
        }
        if !matches!(state, Settlement::Final | Settlement::Reversed) {
            return Err(PortfolioError::Unsettled);
        }
        self.ledger(instrument)?;
        self.historical = Some((
            key,
            PortfolioTrade {
                instrument,
                trade: Trade {
                    execution,
                    state: Some(state),
                },
            },
        ));
        Ok(())
    }
    pub fn detach_terminal(&mut self, key: &ExecutionKey) -> Result<PortfolioTrade> {
        let (id, row) = self.historical.ok_or(PortfolioError::HistoricalExecution)?;
        if id != *key {
            return Err(PortfolioError::HistoricalExecution);
        }
        self.historical = None;
        Ok(row)
    }
    /// Remove redeemed, empty inventories and their terminal execution objects.
    /// Cash (including all fees and other instruments' provisional holds) stays
    /// unchanged. This is not an eviction policy or an identity-reuse permit:
    /// the journal owner must check retired identities before register/observe.
    pub fn retire_redeemed(&mut self, instruments: &[InstrumentId]) -> Result<PortfolioArchive> {
        self.check_detached()?;
        if instruments.is_empty() || instruments.len() > self.inventories.len() {
            return Err(PortfolioError::UnknownInstrument);
        }
        let mut inventories = Vec::new();
        for &id in instruments {
            if inventories.iter().any(|(old, _, _)| *old == id) {
                return Err(PortfolioError::DuplicateInstrument);
            }
            let shares = self
                .inventories
                .get(&id)
                .ok_or(PortfolioError::UnknownInstrument)?;
            let Some(Closure::Payout(redemption)) = self.redemptions.get(&id) else {
                return Err(PortfolioError::Unsettled);
            };
            if shares.settled != 0 || shares.debit != 0 || shares.credit != 0 {
                return Err(PortfolioError::Unsettled);
            }
            inventories.push((id, *redemption, Micros::new(shares.fees)));
        }
        let mut trades = Vec::new();
        for (&key, &row) in &self.trades {
            if instruments.contains(&row.instrument) {
                if !matches!(
                    row.trade.state(),
                    Some(Settlement::Final | Settlement::Reversed)
                ) {
                    return Err(PortfolioError::Unsettled);
                }
                trades.push((key, row));
            }
        }
        for &id in instruments {
            self.inventories.remove(&id);
            self.inventory_revisions.remove(&id);
            self.redemptions.remove(&id);
        }
        for (key, _) in &trades {
            self.trades.remove(key);
        }
        Ok(PortfolioArchive {
            inventories,
            trades,
        })
    }
    /// Authority is supplied by the caller. No price, elapsed time or stream fact
    /// establishes that authority here. Persist the evidence before visibility.
    pub fn redeem(&mut self, instrument: InstrumentId, payout: Micros) -> Result<Redemption> {
        self.check_detached()?;
        if let Some(old) = self.redemptions.get(&instrument) {
            let Closure::Payout(old) = old else {
                return Err(PortfolioError::ClosedInstrument);
            };
            return if old.payout_micros == payout.micros() {
                Ok(*old)
            } else {
                Err(PortfolioError::ChangedPayout)
            };
        }
        if !(0..=1_000_000).contains(&payout.micros()) {
            return Err(TypesError::OutOfRange.into());
        }
        let mut shares = self.ledger(instrument)?.shares;
        if shares.debit != 0
            || shares.credit != 0
            || shares.settled < 0
            || self.trades.values().any(|r| {
                r.instrument == instrument
                    && !matches!(
                        r.trade.state(),
                        Some(Settlement::Final | Settlement::Reversed)
                    )
            })
        {
            return Err(PortfolioError::Unsettled);
        }
        let amount = i128::from(shares.settled)
            .checked_mul(i128::from(payout.micros()))
            .ok_or(TypesError::Overflow)?
            / 1_000_000;
        let row = Redemption {
            payout_micros: payout.micros(),
            shares_micros: shares.settled,
            cash_micros: i64::try_from(amount).map_err(|_| TypesError::Overflow)?,
        };
        let mut cash = self.cash;
        cash.settled = cash
            .settled
            .checked_add(row.cash_micros)
            .ok_or(TypesError::Overflow)?;
        cash.exposure()?;
        shares.settled = 0;
        self.cash = cash;
        self.inventories.insert(instrument, shares);
        self.redemptions.insert(instrument, Closure::Payout(row));
        Ok(row)
    }
    /// Convert complete terminal inventories into an exact total cash amount.
    /// The journal owner supplies verified authority and durable retry identity.
    /// Cash need not imply a representable fixed-point per-share payout rate.
    pub fn convert_inventory(
        &mut self,
        inventories: &[(InstrumentId, Micros)],
        proceeds: Micros,
    ) -> Result<()> {
        self.check_detached()?;
        if inventories.is_empty() || inventories.len() > self.inventories.len() {
            return Err(PortfolioError::UnknownInstrument);
        }
        let mut total = 0i128;
        for (index, &(id, expected)) in inventories.iter().enumerate() {
            if inventories
                .iter()
                .take(index)
                .any(|(other, _)| *other == id)
            {
                return Err(PortfolioError::DuplicateInstrument);
            }
            if self.closed(id) {
                return Err(PortfolioError::ClosedInstrument);
            }
            let shares = self.ledger(id)?.shares;
            if expected.micros() <= 0
                || shares.settled != expected.micros()
                || shares.debit != 0
                || shares.credit != 0
                || self.trades.values().any(|r| {
                    r.instrument == id
                        && !matches!(
                            r.trade.state(),
                            Some(Settlement::Final | Settlement::Reversed)
                        )
                })
            {
                return Err(PortfolioError::Unsettled);
            }
            total = total
                .checked_add(i128::from(expected.micros()))
                .ok_or(TypesError::Overflow)?;
        }
        if proceeds.micros() < 0 || i128::from(proceeds.micros()) > total {
            return Err(TypesError::OutOfRange.into());
        }
        let mut cash = self.cash;
        cash.settled = cash
            .settled
            .checked_add(proceeds.micros())
            .ok_or(TypesError::Overflow)?;
        cash.exposure()?;
        // No validation remains after this point: all assets publish together.
        self.cash = cash;
        for &(id, _) in inventories {
            if let Some(shares) = self.inventories.get_mut(&id) {
                shares.settled = 0;
            }
            self.redemptions.insert(id, Closure::Converted);
        }
        Ok(())
    }
    fn prepare(
        &self,
        instrument: InstrumentId,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<ExecutionChange> {
        if self.historical.is_some_and(|(id, _)| id != key)
            || self
                .historical_inventory
                .is_some_and(|(id, _)| id != instrument)
        {
            return Err(PortfolioError::HistoricalExecution);
        }
        let mut row = if let Some(old) = self.trade(&key) {
            if old.instrument != instrument {
                return Err(PortfolioError::ChangedInstrument);
            }
            if old.trade.execution() != execution {
                return Err(SettlementError::ChangedExecution.into());
            }
            *old
        } else {
            if self.closed(instrument) {
                return Err(PortfolioError::ClosedInstrument);
            }
            if self.trades.len() >= self.execution_capacity {
                return Err(PortfolioError::Capacity);
            }
            PortfolioTrade {
                instrument,
                trade: Trade::new(execution),
            }
        };
        let before = row.trade.state();
        let mut ledger = self.ledger(instrument)?;
        let effect = row.trade.observe(&mut ledger, reported, evidence)?;
        let revision = self
            .execution_revision
            .checked_add(1)
            .ok_or(TypesError::Overflow)?;
        Ok(ExecutionChange {
            revision,
            order: key.order(),
            before,
            row,
            ledger,
            effect,
        })
    }
    /// Pure preflight; the serial journal owner must persist identical inputs.
    pub fn preview(
        &self,
        instrument: InstrumentId,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<Effect> {
        self.prepare(instrument, key, execution, reported, evidence)
            .map(ExecutionChange::effect)
    }
    pub fn projected(
        &self,
        instrument: InstrumentId,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<ExecutionChange> {
        self.prepare(instrument, key, execution, reported, evidence)
    }
    pub fn observe(
        &mut self,
        instrument: InstrumentId,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<Effect> {
        self.observe_change(instrument, key, execution, reported, evidence)
            .map(ExecutionChange::effect)
    }
    pub fn observe_change(
        &mut self,
        instrument: InstrumentId,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<ExecutionChange> {
        let change = self.prepare(instrument, key, execution, reported, evidence)?;
        if matches!(
            (change.before, change.state()),
            (None, Some(Settlement::Provisional | Settlement::Final))
                | (Some(Settlement::Provisional), Some(Settlement::Reversed))
        ) {
            self.inventory_revisions.insert(instrument, change.revision);
        }
        self.execution_revision = change.revision;
        self.cash = change.ledger.cash;
        if let Some((_, shares)) = &mut self.historical_inventory {
            *shares = change.ledger.shares;
        } else {
            self.inventories.insert(instrument, change.ledger.shares);
        }
        if let Some((_, row)) = &mut self.historical {
            // prepare admits only the attached key; terminal observation cannot
            // change its economic terms/state or any aggregate money.
            *row = change.row;
        } else {
            self.trades.insert(key, change.row);
        }
        Ok(change)
    }
}
