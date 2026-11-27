//! Track the unspent reservation so recovery preserves buying limits.
//! Consume each fill once. Keep the hold when evidence is ambiguous.
//! Rejected: a separate reservation file.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use pm_types::{notional, Intent, IntentId, Micros, TypesError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RiskDecision {
    Reserved(Reservation),
    Rejected(TypesError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reservation {
    intent: IntentId,
    held: Micros,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseReason {
    Canceled,
    Matched,
    OperatorCommand,
}

pub fn reserve(intent: &Intent) -> RiskDecision {
    match notional(intent.price(), intent.size()) {
        Ok(held) => RiskDecision::Reserved(Reservation {
            intent: intent.id(),
            held,
        }),
        Err(error) => RiskDecision::Rejected(error),
    }
}

impl Reservation {
    pub fn intent(&self) -> IntentId {
        self.intent
    }
    pub fn held(&self) -> Micros {
        self.held
    }

    /// Zero spending returns Zero. Negative spending or spending above the hold returns OutOfRange.
    pub fn apply(&mut self, spent: Micros) -> Result<(), TypesError> {
        if spent.micros() == 0 {
            return Err(TypesError::Zero);
        }
        if spent.micros() < 0 || spent > self.held {
            return Err(TypesError::OutOfRange);
        }
        self.held = Micros::new(
            self.held
                .micros()
                .checked_sub(spent.micros())
                .ok_or(TypesError::Overflow)?,
        );
        Ok(())
    }

    pub fn release(&mut self, reason: ReleaseReason) -> Result<Micros, TypesError> {
        match reason {
            ReleaseReason::Canceled | ReleaseReason::Matched | ReleaseReason::OperatorCommand => {
                Ok(core::mem::replace(&mut self.held, Micros::new(0)))
            }
        }
    }
}
