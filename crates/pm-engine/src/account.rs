//! One account owns orders, reservations and canonical execution money.
//! Validate before publishing either ledger or order; projections grant no sends.
//! See docs/SHARED_EXECUTION_ACCOUNT.md for history and adapter boundaries.
use crate::{require, Result};
use pm_ledger::{Evidence, Execution, ExecutionChange, ExecutionKey, PortfolioBook, Settlement};
#[cfg(any(feature = "paired-paper", test))]
use pm_ledger::{PortfolioArchive, Redemption};
use pm_oms::{Order, OrderEvent, OrderState};
use pm_risk::{Discovery, Hold, OrderRisk};
use pm_types::{InstrumentId, Micros, Qty, TypesError};
use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut},
};

pub trait Context {
    fn execution_allowed(&self) -> bool {
        true
    }
    fn discovery(&self) -> Discovery {
        Discovery::default()
    }
    fn legacy_hold(&self) -> Option<Hold> {
        None
    }
}

#[derive(Clone)]
pub struct Record<Data> {
    core: Order,
    data: Data,
}
impl<Data> Deref for Record<Data> {
    type Target = Data;
    fn deref(&self) -> &Data {
        &self.data
    }
}
impl<Data> DerefMut for Record<Data> {
    fn deref_mut(&mut self) -> &mut Data {
        &mut self.data
    }
}
impl<Data: Context> Record<Data> {
    pub fn new(risk: OrderRisk, data: Data) -> Result<Self> {
        Ok(Self {
            core: Order::prepared(risk)?,
            data,
        })
    }
    pub fn core(&self) -> &Order {
        &self.core
    }
    pub fn state(&self) -> OrderState {
        self.core.state()
    }
    pub fn terminal(&self) -> bool {
        self.core.terminal()
    }
    #[cfg(feature = "paired-paper")]
    pub fn active(&self) -> bool {
        self.core.active()
    }
    pub fn matched(&self) -> i64 {
        self.core.risk().matched()
    }
    pub fn transition(&mut self, event: OrderEvent) -> Result<()> {
        Ok(self.core.transition(event)?)
    }
    pub fn observe_state(
        &mut self,
        state: OrderState,
        matched: i64,
        definitive: bool,
    ) -> Result<()> {
        Ok(self.core.observe_state(state, matched, definitive)?)
    }
    #[cfg(any(
        feature = "paper",
        feature = "paired-paper",
        feature = "auto-strategy",
        test
    ))]
    pub fn cancel_confirmed(&mut self) -> Result<()> {
        Ok(self.core.cancel_confirmed()?)
    }
    pub fn hold(&self) -> Result<Hold> {
        self.hold_with(&self.core)
    }
    fn hold_with(&self, core: &Order) -> Result<Hold> {
        Ok(match self.data.legacy_hold() {
            Some(hold) => hold,
            None => core.risk().hold(self.data.discovery())?,
        })
    }
}

#[derive(Clone, Copy)]
pub struct ExecutionFact {
    pub instrument: InstrumentId,
    pub key: ExecutionKey,
    pub execution: Execution,
    pub state: Settlement,
    pub evidence: Evidence,
}
#[derive(Clone, Copy)]
pub struct Projection {
    change: ExecutionChange,
    order: Option<Order>,
}
impl Projection {
    pub fn change(&self) -> ExecutionChange {
        self.change
    }
    pub fn order(&self) -> Option<&Order> {
        self.order.as_ref()
    }
}

#[derive(Clone)]
pub struct ExecutionAccount<Data> {
    ledger: PortfolioBook,
    orders: BTreeMap<u64, Record<Data>>,
    order_limit: Option<usize>,
    retired_through: u64,
}
impl<Data: Context> ExecutionAccount<Data> {
    /// Data-only transaction preview; the caller must reject linear capabilities.
    #[cfg(feature = "auto-strategy")]
    pub fn snapshot_with(&self, copy: impl Fn(&Data) -> Result<Data>) -> Result<Self> {
        let orders = self
            .orders
            .iter()
            .map(|(id, order)| {
                Ok((
                    *id,
                    Record {
                        core: order.core,
                        data: copy(&order.data)?,
                    },
                ))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            ledger: self.ledger.clone(),
            orders,
            order_limit: self.order_limit,
            retired_through: self.retired_through,
        })
    }
    pub fn new(
        cash: Micros,
        opening: &[(InstrumentId, Micros)],
        instruments: usize,
        executions: usize,
        orders: Option<usize>,
    ) -> Result<Self> {
        require(orders != Some(0), "zero account order capacity")?;
        Ok(Self {
            ledger: PortfolioBook::new(cash, opening, instruments, executions)?,
            orders: BTreeMap::new(),
            order_limit: orders,
            retired_through: 0,
        })
    }
    pub fn book(&self) -> &PortfolioBook {
        &self.ledger
    }
    pub fn orders(&self) -> &BTreeMap<u64, Record<Data>> {
        &self.orders
    }
    pub fn order_mut(&mut self, id: &u64) -> Option<&mut Record<Data>> {
        self.orders.get_mut(id)
    }
    pub fn orders_mut(&mut self) -> impl Iterator<Item = &mut Record<Data>> {
        self.orders.values_mut()
    }
    pub fn insert(&mut self, order: Record<Data>) -> Result<()> {
        let intent = order.core.risk().intent();
        let id = intent.id().get();
        require(
            id > self.retired_through && !self.orders.contains_key(&id),
            "duplicate or retired account order",
        )?;
        require(
            self.order_limit.is_none_or(|n| self.orders.len() < n),
            "account order capacity",
        )?;
        require(
            order.core.state() == OrderState::Unknown,
            "account order must be prepared",
        )?;
        Order::prepared(*order.core.risk())?;
        self.ledger.ledger(intent.instrument())?;
        self.orders.insert(id, order);
        Ok(())
    }
    pub fn projected(&self, fact: ExecutionFact) -> Result<Projection> {
        let id = fact.key.order().get();
        let owner = self.orders.get(&id);
        require(
            owner.is_some()
                || (id <= self.retired_through && self.ledger.trade(&fact.key).is_some()),
            "missing execution owner",
        )?;
        require(
            owner.is_none_or(|o| o.data.execution_allowed()),
            "unsigned order cannot own executions",
        )?;
        let change = self.ledger.projected(
            fact.instrument,
            fact.key,
            fact.execution,
            fact.state,
            fact.evidence,
        )?;
        let order = owner.map(|o| o.core.projected(change)).transpose()?;
        Ok(Projection { change, order })
    }
    pub fn execute(
        &mut self,
        fact: ExecutionFact,
        check: impl FnOnce(&Projection) -> Result<()>,
    ) -> Result<ExecutionChange> {
        let projected = self.projected(fact)?;
        check(&projected)?;
        let update = match projected.order {
            Some(core) => Some((
                self.orders
                    .get_mut(&fact.key.order().get())
                    .ok_or(crate::Error::Invalid("missing execution owner"))?,
                core,
            )),
            None => None,
        };
        // No operation between projection and commit can change this account.
        // Ledger preparation checks every fallible arithmetic/identity operation.
        let change = self.ledger.observe_change(
            fact.instrument,
            fact.key,
            fact.execution,
            fact.state,
            fact.evidence,
        )?;
        if let Some((owner, core)) = update {
            owner.core = core;
        }
        Ok(change)
    }
    #[cfg(any(feature = "paper", feature = "paired-paper", test))]
    pub fn observe(&mut self, fact: ExecutionFact) -> Result<ExecutionChange> {
        self.execute(fact, |_| Ok(()))
    }
    fn reservations_after(
        &self,
        instrument: Option<InstrumentId>,
        changed: Option<(u64, &Order)>,
    ) -> Result<(i128, i128)> {
        self.reservations_excluding(instrument, changed, None)
    }
    fn reservations_excluding(
        &self,
        instrument: Option<InstrumentId>,
        changed: Option<(u64, &Order)>,
        excluded: Option<u64>,
    ) -> Result<(i128, i128)> {
        let (mut cash, mut shares) = (0i128, 0i128);
        for (&id, order) in &self.orders {
            if excluded == Some(id) {
                continue;
            }
            let core = changed
                .filter(|(other, _)| *other == id)
                .map_or(&order.core, |(_, core)| core);
            match order.hold_with(core)? {
                Hold::Cash(n) => {
                    cash = cash
                        .checked_add(i128::from(n.micros()))
                        .ok_or(TypesError::Overflow)?
                }
                Hold::Shares(n) if instrument == Some(core.risk().intent().instrument()) => {
                    shares = shares
                        .checked_add(i128::from(n.map_or(0, Qty::micros)))
                        .ok_or(TypesError::Overflow)?
                }
                Hold::Shares(_) => (),
            }
        }
        Ok((cash, shares))
    }
    #[cfg(any(feature = "paper", test))]
    pub fn reservations(&self, instrument: InstrumentId) -> Result<(i64, i64)> {
        let (cash, shares) = self.reservations_after(Some(instrument), None)?;
        Ok((narrow(cash)?, narrow(shares)?))
    }
    #[cfg(any(feature = "paired-paper", test))]
    pub fn held_cash(&self) -> Result<i64> {
        narrow(self.reservations_after(None, None)?.0)
    }
    #[cfg(any(feature = "paired-paper", test))]
    pub fn free_cash(&self) -> Result<i64> {
        difference(
            self.ledger.available_cash()?.micros(),
            self.reservations_after(None, None)?.0,
        )
    }
    pub fn available(&self, instrument: InstrumentId) -> Result<(i64, i64)> {
        let ledger = self.ledger.ledger(instrument)?;
        self.available_from(
            instrument,
            ledger.available_cash()?.micros(),
            ledger.available_shares()?.micros(),
        )
    }
    pub fn available_from(
        &self,
        instrument: InstrumentId,
        cash: i64,
        shares: i64,
    ) -> Result<(i64, i64)> {
        self.available_from_excluding(instrument, cash, shares, None)
    }
    /// Read-only admission view for upgrading one unsigned reservation. The
    /// caller validates its ownership; every other hold remains deducted.
    pub fn available_from_excluding(
        &self,
        instrument: InstrumentId,
        cash: i64,
        shares: i64,
        excluded: Option<u64>,
    ) -> Result<(i64, i64)> {
        let held = self.reservations_excluding(Some(instrument), None, excluded)?;
        Ok((difference(cash, held.0)?, difference(shares, held.1)?))
    }
    pub fn available_after(&self, projected: &Projection) -> Result<(i64, i64)> {
        let ledger = projected.change.ledger();
        let changed = projected
            .order
            .as_ref()
            .map(|o| (projected.change.order().get(), o));
        let held = self.reservations_after(Some(projected.change.instrument()), changed)?;
        Ok((
            difference(ledger.available_cash()?.micros(), held.0)?,
            difference(ledger.available_shares()?.micros(), held.1)?,
        ))
    }
    #[cfg(any(feature = "paired-paper", test))]
    pub fn retire(&mut self, through: u64, expected: &[u64]) -> Result<()> {
        require(
            through >= self.retired_through,
            "account retirement regressed",
        )?;
        let mut retired = Vec::new();
        for (&id, record) in self.orders.range(..=through) {
            require(
                !record.core.waiting(),
                "account retirement crosses pending delivery",
            )?;
            if record.terminal() {
                require(
                    !record.core.risk().pending(record.data.discovery()),
                    "account retirement evidence debt",
                )?;
                let empty = match record.hold()? {
                    Hold::Cash(n) => n.micros() == 0,
                    Hold::Shares(n) => n.is_none(),
                };
                require(empty, "account retirement reserve")?;
                retired.push(id);
            }
        }
        require(retired == expected, "account retirement identities")?;
        for id in retired {
            self.orders.remove(&id);
        }
        self.retired_through = through;
        Ok(())
    }
    #[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
    pub fn register(&mut self, instrument: InstrumentId) -> Result<()> {
        Ok(self.ledger.register(instrument)?)
    }
    #[cfg(any(feature = "paired-paper", test))]
    pub fn redeem(&mut self, instrument: InstrumentId, payout: Micros) -> Result<Redemption> {
        Ok(self.ledger.redeem(instrument, payout)?)
    }
    #[cfg(any(feature = "paired-paper", test))]
    pub fn retire_redeemed(&mut self, instruments: &[InstrumentId]) -> Result<PortfolioArchive> {
        require(
            self.orders
                .values()
                .all(|o| !instruments.contains(&o.core.risk().intent().instrument())),
            "account archive still owns orders",
        )?;
        Ok(self.ledger.retire_redeemed(instruments)?)
    }
}
fn difference(balance: i64, held: i128) -> Result<i64> {
    narrow(
        i128::from(balance)
            .checked_sub(held)
            .ok_or(TypesError::Overflow)?,
    )
}
fn narrow(value: i128) -> Result<i64> {
    Ok(i64::try_from(value).map_err(|_| TypesError::Overflow)?)
}

#[cfg(test)]
mod tests;
