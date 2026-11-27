//! Fold booked fills to recover cash and inventory for one instrument.
//! Count each trade once. Reject arithmetic errors before changing either balance.
//! Rejected: a separate durable ledger.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use pm_types::{notional, Micros, Price, Qty, Side, TypesError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ledger {
    cash: Micros,
    inventory: Option<Qty>,
}

impl Ledger {
    pub fn new(cash: Micros) -> Self {
        Self {
            cash,
            inventory: None,
        }
    }
    pub fn cash(&self) -> Micros {
        self.cash
    }
    pub fn inventory(&self) -> Option<Qty> {
        self.inventory
    }

    pub fn apply(&mut self, side: Side, price: Price, qty: Qty) -> Result<(), TypesError> {
        let cost = notional(price, qty)?;
        let position = self.inventory.map_or(0, Qty::micros);
        let (cash, remaining) = match side {
            Side::Buy => {
                if self.cash < cost {
                    return Err(TypesError::OutOfRange);
                }
                (
                    self.cash.micros().checked_sub(cost.micros()),
                    position.checked_add(qty.micros()),
                )
            }
            Side::Sell => {
                if position < qty.micros() {
                    return Err(TypesError::OutOfRange);
                }
                (
                    self.cash.micros().checked_add(cost.micros()),
                    position.checked_sub(qty.micros()),
                )
            }
        };
        let cash = Micros::new(cash.ok_or(TypesError::Overflow)?);
        let inventory = match remaining.ok_or(TypesError::Overflow)? {
            0 => None,
            amount => Some(Qty::new(amount)?),
        };
        *self = Self { cash, inventory };
        Ok(())
    }
}
