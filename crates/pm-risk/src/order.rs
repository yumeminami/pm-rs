//! One financial owner per order, fed by the canonical execution ledger.
//! Current-state projection precedes publication; no I/O or adapter mode here.
//! See docs/SHARED_ORDER_RISK.md for limits, history and release authority.
use crate::Hold;
use pm_ledger::{ExecutionChange, Settlement};
use pm_types::{Intent, Micros, Qty, Side, TypesError};

type Result<T> = core::result::Result<T, TypesError>;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct ExecutionTotals {
    pub gross: i64,
    pub net: i64,
    pub cash_fees: i64,
    pub share_fees: i64,
    pub reversed: u32,
    pub gross_cash: Option<i64>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    pub quantity: i64,
    pub cursor: bool,
    pub pending: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum OrderLimit {
    Intent { cash_fee: i64, share_fee: i64 },
    CashCeiling(i64),
}
/// Data only: provenance must be verified before restoring a checkpoint.
/// It is neither execution evidence nor permission to release a reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderRiskCheckpoint {
    pub execution_revision: u64,
    pub intent: Intent,
    pub limit: OrderLimit,
    pub totals: ExecutionTotals,
    pub matched: i64,
    pub closed: bool,
    pub reconcile: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct OrderRisk {
    execution_revision: u64,
    intent: Intent,
    limit: OrderLimit,
    totals: ExecutionTotals,
    matched: i64,
    closed: bool,
    reconcile: bool,
}
impl OrderRisk {
    pub fn checkpoint(&self) -> OrderRiskCheckpoint {
        OrderRiskCheckpoint {
            execution_revision: self.execution_revision,
            intent: self.intent,
            limit: self.limit,
            totals: self.totals,
            matched: self.matched,
            closed: self.closed,
            reconcile: self.reconcile,
        }
    }
    /// Restore an authenticated, journal-derived checkpoint. Structural checks
    /// do not authenticate its source; the adapter must establish that first.
    pub fn from_checkpoint(saved: OrderRiskCheckpoint) -> Result<Self> {
        let mut restored = match saved.limit {
            OrderLimit::Intent {
                cash_fee,
                share_fee,
            } => Self::new(saved.intent, Micros::new(cash_fee), Micros::new(share_fee))?,
            OrderLimit::CashCeiling(cap) => Self::cash_ceiling(saved.intent, Micros::new(cap))?,
        };
        restored.observe_matched(saved.matched)?;
        let t = saved.totals;
        let tracks_cash =
            saved.intent.budget().is_some() || matches!(saved.limit, OrderLimit::CashCeiling(_));
        if t.gross < 0
            || t.net < 0
            || t.net > t.gross
            || t.cash_fees < 0
            || t.share_fees < 0
            || t.gross_cash.is_some_and(|n| n < 0)
            || t.gross_cash.is_some() != (tracks_cash && saved.execution_revision > 0)
            || (saved.execution_revision == 0 && t != ExecutionTotals::default())
            || (saved.execution_revision > 0 && t.gross == 0)
            || u64::from(t.reversed) > saved.execution_revision
        {
            return Err(TypesError::OutOfRange);
        }
        restored.execution_revision = saved.execution_revision;
        restored.totals = t;
        restored.closed = saved.closed;
        restored.reconcile = saved.reconcile;
        Ok(restored)
    }
    pub fn new(intent: Intent, cash_fee: Micros, share_fee: Micros) -> Result<Self> {
        if cash_fee.micros() < 0 || share_fee.micros() < 0 {
            return Err(TypesError::OutOfRange);
        }
        Ok(Self {
            execution_revision: 0,
            intent,
            limit: OrderLimit::Intent {
                cash_fee: cash_fee.micros(),
                share_fee: share_fee.micros(),
            },
            totals: ExecutionTotals::default(),
            matched: 0,
            closed: false,
            reconcile: false,
        })
    }
    /// All-in limit, including modeled fees and per-execution rounding allowance.
    pub fn cash_ceiling(intent: Intent, ceiling: Micros) -> Result<Self> {
        if intent.side() != Side::Buy || ceiling.micros() <= 0 {
            return Err(TypesError::OutOfRange);
        }
        let required = match crate::requirement(&intent)? {
            Hold::Cash(cash) => cash.micros(),
            Hold::Shares(_) => return Err(TypesError::OutOfRange),
        };
        if ceiling.micros() < required {
            return Err(TypesError::OutOfRange);
        }
        let mut state = Self::new(intent, Micros::new(0), Micros::new(0))?;
        state.limit = OrderLimit::CashCeiling(ceiling.micros());
        Ok(state)
    }
    pub fn totals(&self) -> ExecutionTotals {
        self.totals
    }
    pub fn intent(&self) -> Intent {
        self.intent
    }
    pub fn matched(&self) -> i64 {
        self.matched
    }
    pub fn is_closed(&self) -> bool {
        self.closed
    }
    pub fn needs_reconcile(&self) -> bool {
        self.reconcile
    }
    pub fn ceiling(&self) -> Option<Micros> {
        match self.limit {
            OrderLimit::CashCeiling(cap) => Some(Micros::new(cap)),
            _ => None,
        }
    }
    pub fn spent(&self) -> Result<Micros> {
        if matches!(self.limit, OrderLimit::Intent { .. }) && self.intent.budget().is_none() {
            return Err(TypesError::OutOfRange);
        }
        add(self.totals.gross_cash.unwrap_or(0), self.totals.cash_fees).map(Micros::new)
    }
    pub fn within_ceiling(&self) -> Result<bool> {
        match self.limit {
            OrderLimit::CashCeiling(cap) => Ok(self.spent()?.micros() <= cap),
            _ => Ok(true),
        }
    }
    pub fn observe_matched(&mut self, quantity: i64) -> Result<()> {
        if quantity < self.matched
            || (self.intent.budget().is_none() && quantity > self.intent.signed_shares().micros())
        {
            return Err(TypesError::OutOfRange);
        }
        self.matched = quantity;
        Ok(())
    }
    /// Order terminality alone does not discharge missing execution evidence.
    pub fn close(&mut self) {
        self.closed = true;
    }
    /// Caller supplies definitive order evidence, never a timeout or lost reply.
    pub fn reconciled(&mut self) {
        self.reconcile = false;
    }
    pub fn pending(&self, discovery: Discovery) -> bool {
        self.reconcile
            || self.matched.max(discovery.quantity) > self.totals.gross
            || discovery.cursor
            || discovery.pending
    }
    /// Caller obtains a fresh ledger projection in the same serial transaction.
    /// The ledger owns deduplication; a copied projection is not new authority.
    pub fn projected(&self, change: ExecutionChange) -> Result<Self> {
        let execution = change.execution();
        if change.order() != self.intent.id()
            || change.instrument() != self.intent.instrument()
            || execution.side() != self.intent.side()
        {
            return Err(TypesError::UnknownOrder);
        }
        let mut next = *self;
        if change.revision() <= self.execution_revision {
            return Err(TypesError::InvalidTransition);
        }
        next.execution_revision = change.revision();
        let quantity = execution.gross_shares()?.micros();
        if change.is_new() {
            if self.intent.budget().is_some() || matches!(self.limit, OrderLimit::CashCeiling(_)) {
                next.totals.gross_cash = Some(add(
                    self.totals.gross_cash.unwrap_or(0),
                    execution.gross_cash()?.micros(),
                )?);
            }
            next.totals.gross = add(self.totals.gross, quantity)?;
            next.totals.cash_fees = add(self.totals.cash_fees, execution.cash_fee().micros())?;
            next.totals.share_fees = add(self.totals.share_fees, execution.share_fee().micros())?;
            if change.state() != Some(Settlement::Reversed) {
                next.totals.net = add(self.totals.net, quantity)?;
            }
        }
        if change.reversed() {
            if !change.is_new() {
                next.totals.net = self
                    .totals
                    .net
                    .checked_sub(quantity)
                    .filter(|n| *n >= 0)
                    .ok_or(TypesError::OutOfRange)?;
            }
            next.totals.reversed = self
                .totals
                .reversed
                .checked_add(1)
                .ok_or(TypesError::Overflow)?;
            next.reconcile = true;
        }
        Ok(next)
    }
    pub fn observe_execution(&mut self, change: ExecutionChange) -> Result<()> {
        *self = self.projected(change)?;
        Ok(())
    }
    pub fn hold(&self, discovery: Discovery) -> Result<Hold> {
        if discovery.quantity < 0 {
            return Err(TypesError::OutOfRange);
        }
        let matched = self.matched.max(discovery.quantity);
        let missing = matched.saturating_sub(self.totals.gross).max(0);
        let terminal_clear = self.closed && missing == 0 && !self.pending(discovery);
        if let OrderLimit::CashCeiling(cap) = self.limit {
            return Ok(Hold::Cash(Micros::new(if terminal_clear {
                0
            } else if self.reconcile {
                cap
            } else {
                cap.saturating_sub(self.spent()?.micros()).max(0)
            })));
        }
        let OrderLimit::Intent {
            cash_fee,
            share_fee,
        } = self.limit
        else {
            return Err(TypesError::OutOfRange);
        };
        if let Some(budget) = self.intent.budget() {
            let gross = if self.reconcile {
                budget.cash().micros()
            } else {
                budget
                    .cash()
                    .micros()
                    .saturating_sub(self.totals.gross_cash.unwrap_or(0))
                    .max(0)
            };
            let fee = cash_fee.saturating_sub(self.totals.cash_fees).max(0);
            return Ok(Hold::Cash(Micros::new(if terminal_clear {
                0
            } else {
                add(gross, fee)?
            })));
        }
        let size = self.intent.signed_shares().micros();
        let remaining = if self.closed {
            0
        } else {
            size.saturating_sub(self.totals.gross.max(matched)).max(0)
        };
        let quantity = if self.reconcile {
            size.max(missing)
        } else {
            let held = add(remaining, missing)?;
            if discovery.cursor {
                held.max(size.saturating_sub(self.totals.gross).max(0))
            } else {
                held
            }
        };
        let amount = match self.intent.side() {
            Side::Buy => add(
                ceil_notional(self.intent.price().pips(), quantity)?,
                if quantity > 0 {
                    cash_fee.saturating_sub(self.totals.cash_fees).max(0)
                } else {
                    0
                },
            )?,
            Side::Sell => add(
                quantity,
                if quantity > 0 {
                    share_fee.saturating_sub(self.totals.share_fees).max(0)
                } else {
                    0
                },
            )?,
        };
        Ok(match self.intent.side() {
            Side::Buy => Hold::Cash(Micros::new(amount)),
            Side::Sell => Hold::Shares(if amount == 0 {
                None
            } else {
                Some(Qty::new(amount)?)
            }),
        })
    }
}
fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).ok_or(TypesError::Overflow)
}
fn ceil_notional(price: u32, quantity: i64) -> Result<i64> {
    let product = i128::from(price)
        .checked_mul(i128::from(quantity))
        .and_then(|n| n.checked_add(9999))
        .ok_or(TypesError::Overflow)?;
    i64::try_from(product / 10_000).map_err(|_| TypesError::Overflow)
}
