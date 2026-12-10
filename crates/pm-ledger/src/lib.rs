//! Fold booked fills to recover cash and inventory for one instrument.
//! Count each trade once. Reject arithmetic errors before changing either balance.
//! Rejected: a separate durable ledger.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

use pm_types::{Micros, Qty, Side, TypesError};

mod settlement;
mod trades;
pub use settlement::{
    Effect, Evidence, Execution, ExecutionChange, PortfolioArchive, PortfolioBook, PortfolioError,
    PortfolioTrade, Redemption, Settlement, SettlementError, SettlementLedger, Trade,
};
pub use trades::ExecutionKey;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Ledger {
    cash: Micros,
    inventory: Option<Qty>,
}

impl Ledger {
    pub fn new(cash: Micros) -> Result<Self, TypesError> {
        if cash.micros() < 0 {
            return Err(TypesError::OutOfRange);
        }
        Ok(Self {
            cash,
            inventory: None,
        })
    }
    pub fn cash(&self) -> Micros {
        self.cash
    }
    pub fn inventory(&self) -> Option<Qty> {
        self.inventory
    }

    pub fn apply(&mut self, side: Side, collateral: Micros, shares: Qty) -> Result<(), TypesError> {
        if collateral.micros() <= 0 {
            return Err(TypesError::OutOfRange);
        }
        let position = self.inventory.map_or(0, Qty::micros);
        let (cash, remaining) = match side {
            Side::Buy => {
                if self.cash < collateral {
                    return Err(TypesError::OutOfRange);
                }
                (
                    self.cash.micros().checked_sub(collateral.micros()),
                    position.checked_add(shares.micros()),
                )
            }
            Side::Sell => {
                if position < shares.micros() {
                    return Err(TypesError::OutOfRange);
                }
                (
                    self.cash.micros().checked_add(collateral.micros()),
                    position.checked_sub(shares.micros()),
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
