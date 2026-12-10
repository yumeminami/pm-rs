//! Actual execution amounts, fees and settlement are distinct from order progress.
//! The engine owns identity deduplication; keep one Trade per (order, execution id).
//! Incoming provisional assets are exposure, not spendable funds. Both ledger and
//! trade state change atomically after checked arithmetic. Never infer fees from
//! an order limit or release provisional funds from an unsolicited stream update.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
use pm_types::{Micros, Qty, Side, TypesError};
mod portfolio;
pub use portfolio::{
    ExecutionChange, PortfolioArchive, PortfolioBook, PortfolioError, PortfolioTrade, Redemption,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum Settlement {
    Provisional,
    Final,
    Reversed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence {
    Stream,
    Direct,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Applied,
    Unchanged,
    VerifyDirectly,
    IgnoredLate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettlementError {
    Amount(TypesError),
    ConflictingFinality,
    ChangedExecution,
    Capacity,
}
impl From<TypesError> for SettlementError {
    fn from(value: TypesError) -> Self {
        Self::Amount(value)
    }
}

/// Exact gross exchange amounts and explicit fees, all in integer micro-units.
/// Fee amounts must be known, including an explicitly evidenced zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct Execution {
    cash: i64,
    shares: i64,
    cash_fee: i64,
    share_fee: i64,
}
impl Execution {
    pub fn new(
        side: Side,
        gross_cash: Micros,
        gross_shares: Qty,
        cash_fee: Micros,
        share_fee: Micros,
    ) -> Result<Self, TypesError> {
        if gross_cash.micros() <= 0 || cash_fee.micros() < 0 || share_fee.micros() < 0 {
            return Err(TypesError::OutOfRange);
        }
        let (cash, shares) = match side {
            Side::Buy => {
                if share_fee.micros() > gross_shares.micros() {
                    return Err(TypesError::OutOfRange);
                }
                (
                    gross_cash
                        .micros()
                        .checked_add(cash_fee.micros())
                        .and_then(i64::checked_neg),
                    gross_shares.micros().checked_sub(share_fee.micros()),
                )
            }
            Side::Sell => {
                if cash_fee.micros() > gross_cash.micros() {
                    return Err(TypesError::OutOfRange);
                }
                (
                    gross_cash.micros().checked_sub(cash_fee.micros()),
                    gross_shares
                        .micros()
                        .checked_add(share_fee.micros())
                        .and_then(i64::checked_neg),
                )
            }
        };
        Ok(Self {
            cash: cash.ok_or(TypesError::Overflow)?,
            shares: shares.ok_or(TypesError::Overflow)?,
            cash_fee: cash_fee.micros(),
            share_fee: share_fee.micros(),
        })
    }
    pub fn cash_delta(self) -> Micros {
        Micros::new(self.cash)
    }
    pub fn side(self) -> Side {
        if self.cash < 0 {
            Side::Buy
        } else {
            Side::Sell
        }
    }
    /// Recover immutable gross terms from checked signed deltas and explicit fees.
    pub fn gross_cash(self) -> Result<Micros, TypesError> {
        let gross = match self.side() {
            Side::Buy => self
                .cash
                .checked_neg()
                .and_then(|n| n.checked_sub(self.cash_fee)),
            Side::Sell => self.cash.checked_add(self.cash_fee),
        };
        gross.map(Micros::new).ok_or(TypesError::Overflow)
    }
    pub fn gross_shares(self) -> Result<Qty, TypesError> {
        let gross = match self.side() {
            Side::Buy => self.shares.checked_add(self.share_fee),
            Side::Sell => self
                .shares
                .checked_neg()
                .and_then(|n| n.checked_sub(self.share_fee)),
        };
        Qty::new(gross.ok_or(TypesError::Overflow)?)
    }
    pub fn share_delta(self) -> Micros {
        Micros::new(self.shares)
    }
    pub fn cash_fee(self) -> Micros {
        Micros::new(self.cash_fee)
    }
    pub fn share_fee(self) -> Micros {
        Micros::new(self.share_fee)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
struct Asset {
    settled: i64,
    debit: i64,
    credit: i64,
    fees: i64,
}
impl Asset {
    fn available(self) -> Result<i64, TypesError> {
        self.settled
            .checked_sub(self.debit)
            .ok_or(TypesError::Overflow)
    }
    fn exposure(self) -> Result<i64, TypesError> {
        self.available()?
            .checked_add(self.credit)
            .ok_or(TypesError::Overflow)
    }
    fn change(
        &mut self,
        delta: i64,
        fee: i64,
        state: Settlement,
        undo: bool,
    ) -> Result<(), TypesError> {
        if state == Settlement::Reversed {
            return Ok(());
        }
        let field = if state == Settlement::Final {
            &mut self.settled
        } else if delta < 0 {
            &mut self.debit
        } else {
            &mut self.credit
        };
        let amount = if state == Settlement::Provisional && delta < 0 {
            delta.checked_neg().ok_or(TypesError::Overflow)?
        } else {
            delta
        };
        *field = if undo {
            field.checked_sub(amount)
        } else {
            field.checked_add(amount)
        }
        .ok_or(TypesError::Overflow)?;
        self.fees = if undo {
            self.fees.checked_sub(fee)
        } else {
            self.fees.checked_add(fee)
        }
        .ok_or(TypesError::Overflow)?;
        if self.debit < 0 || self.credit < 0 || self.fees < 0 {
            return Err(TypesError::OutOfRange);
        }
        self.exposure()?;
        Ok(())
    }
}

/// One instrument. Negative spendable balances are real reconciliation deficits,
/// not a reason to discard a verified execution. Risk must refuse new orders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SettlementLedger {
    cash: Asset,
    shares: Asset,
}
impl SettlementLedger {
    pub fn new(cash: Micros, shares: Micros) -> Result<Self, TypesError> {
        if cash.micros() < 0 || shares.micros() < 0 {
            return Err(TypesError::OutOfRange);
        }
        Ok(Self {
            cash: Asset {
                settled: cash.micros(),
                ..Asset::default()
            },
            shares: Asset {
                settled: shares.micros(),
                ..Asset::default()
            },
        })
    }
    pub fn cash(&self) -> Result<Micros, TypesError> {
        self.cash.exposure().map(Micros::new)
    }
    pub fn inventory(&self) -> Result<Micros, TypesError> {
        self.shares.exposure().map(Micros::new)
    }
    pub fn available_cash(&self) -> Result<Micros, TypesError> {
        self.cash.available().map(Micros::new)
    }
    pub fn available_shares(&self) -> Result<Micros, TypesError> {
        self.shares.available().map(Micros::new)
    }
    pub fn settled_cash(&self) -> Micros {
        Micros::new(self.cash.settled)
    }
    pub fn settled_shares(&self) -> Micros {
        Micros::new(self.shares.settled)
    }
    pub fn cash_fees(&self) -> Micros {
        Micros::new(self.cash.fees)
    }
    pub fn share_fees(&self) -> Micros {
        Micros::new(self.shares.fees)
    }

    fn change(
        &mut self,
        execution: Execution,
        state: Settlement,
        undo: bool,
    ) -> Result<(), TypesError> {
        self.cash
            .change(execution.cash, execution.cash_fee, state, undo)?;
        self.shares
            .change(execution.shares, execution.share_fee, state, undo)
    }
}

/// The identity owner must reject changed economic terms for an existing key.
/// Observing this stored trade repeatedly never books it twice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct Trade {
    execution: Execution,
    state: Option<Settlement>,
}
impl Trade {
    pub fn new(execution: Execution) -> Self {
        Self {
            execution,
            state: None,
        }
    }
    pub fn execution(&self) -> Execution {
        self.execution
    }
    pub fn state(&self) -> Option<Settlement> {
        self.state
    }

    pub fn observe(
        &mut self,
        ledger: &mut SettlementLedger,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<Effect, SettlementError> {
        let needs_lookup = evidence == Evidence::Stream && reported != Settlement::Provisional;
        let target = if needs_lookup {
            Settlement::Provisional
        } else {
            reported
        };
        if let Some(old @ (Settlement::Final | Settlement::Reversed)) = self.state {
            if evidence == Evidence::Direct
                && reported != Settlement::Provisional
                && old != reported
            {
                return Err(SettlementError::ConflictingFinality);
            }
            return Ok(if old == reported {
                Effect::Unchanged
            } else {
                Effect::IgnoredLate
            });
        }
        if self.state != Some(target) {
            let mut updated = *ledger;
            if let Some(old) = self.state {
                updated.change(self.execution, old, true)?;
            }
            updated.change(self.execution, target, false)?;
            *ledger = updated;
            self.state = Some(target);
        } else if !needs_lookup {
            return Ok(Effect::Unchanged);
        }
        Ok(if needs_lookup {
            Effect::VerifyDirectly
        } else {
            Effect::Applied
        })
    }
}
