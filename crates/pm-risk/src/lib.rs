//! Track the unspent reservation so recovery preserves buying limits.
//! Consume each fill once. Keep the hold when evidence is ambiguous.
//! Rejected: a separate reservation file.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use pm_types::{notional, Intent, IntentId, Micros, Qty, Side, TypesError};
mod order;
pub use order::{Discovery, ExecutionTotals, OrderLimit, OrderRisk, OrderRiskCheckpoint};

#[derive(Debug, Eq, PartialEq)]
pub enum RiskDecision {
    Reserved(Reservation),
    Rejected(TypesError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub enum Hold {
    Cash(Micros),
    Shares(Option<Qty>),
}

/// A reservation can be released once.
///
/// ```
/// use pm_risk::{Reservation, ReleaseReason};
/// fn release(r: Reservation) { let _ = r.release(ReleaseReason::Canceled); }
/// ```
/// reservation_release_twice
/// ```compile_fail
/// use pm_risk::{Reservation, ReleaseReason};
/// fn release(r: Reservation) {
///     let _ = r.release(ReleaseReason::Canceled);
///     let _ = r.release(ReleaseReason::Canceled);
/// }
/// ```
/// reservation_clone
/// ```compile_fail
/// use pm_risk::Reservation;
/// fn duplicate(r: Reservation) { let _ = r.clone(); }
/// ```
#[derive(Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Reservation {
    intent: Intent,
    held: Hold,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseReason {
    Canceled,
    Matched,
    OperatorCommand,
    Returned,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ReleaseError {
    ResidualHold(Reservation),
}

/// Pure amount calculation; does not grant reservation ownership.
pub fn requirement(intent: &Intent) -> Result<Hold, TypesError> {
    match intent.side() {
        Side::Buy => match intent.budget() {
            Some(b) => Ok(Hold::Cash(b.cash())),
            None => notional(intent.price(), intent.signed_shares()).map(Hold::Cash),
        },
        Side::Sell => Ok(Hold::Shares(Some(intent.signed_shares()))),
    }
}
pub fn reserve(intent: &Intent) -> RiskDecision {
    match requirement(intent) {
        Ok(held) => RiskDecision::Reserved(Reservation {
            intent: *intent,
            held,
        }),
        Err(error) => RiskDecision::Rejected(error),
    }
}

impl Reservation {
    pub fn intent(&self) -> IntentId {
        self.intent.id()
    }
    pub fn reserved_intent(&self) -> Intent {
        self.intent
    }
    pub fn held(&self) -> Hold {
        self.held
    }

    pub fn apply(&mut self, spent: Hold) -> Result<(), TypesError> {
        let (held, amount) = match (self.held, spent) {
            (Hold::Cash(h), Hold::Cash(s)) => (h.micros(), s.micros()),
            (Hold::Shares(h), Hold::Shares(s)) => {
                (h.map_or(0, Qty::micros), s.map_or(0, Qty::micros))
            }
            _ => return Err(TypesError::OutOfRange),
        };
        if amount == 0 {
            return Err(TypesError::Zero);
        }
        if amount < 0 || amount > held {
            return Err(TypesError::OutOfRange);
        }
        let left = held.checked_sub(amount).ok_or(TypesError::Overflow)?;
        self.held = match spent {
            Hold::Cash(_) => Hold::Cash(Micros::new(left)),
            Hold::Shares(_) if left == 0 => Hold::Shares(None),
            Hold::Shares(_) => Hold::Shares(Some(Qty::new(left)?)),
        };
        Ok(())
    }

    pub fn release(self, reason: ReleaseReason) -> Result<Hold, ReleaseError> {
        if reason == ReleaseReason::Matched
            && self.held != Hold::Cash(Micros::new(0))
            && self.held != Hold::Shares(None)
        {
            return Err(ReleaseError::ResidualHold(self));
        }
        Ok(self.held)
    }
}
