//! Track the unspent reservation so recovery preserves buying limits.
//! Consume each fill once. Keep the hold when evidence is ambiguous.
//! Rejected: a separate reservation file.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use pm_types::{IntentId, Micros, TypesError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RiskDecision {
    Reserved(Reservation),
    Rejected(TypesError),
}

// The design scaffold has no methods that read these private fields yet.
#[allow(dead_code)]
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
