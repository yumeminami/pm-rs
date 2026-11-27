//! Order evidence determines whether an intent is still active.
//! Hold on ambiguous replies. Refuse duplicate preparation and adoption on mismatch.
//! Rejected: sending again when a lookup misses.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use pm_types::Qty;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderState {
    Unknown,
    UnknownHeld,
    Ack,
    Live,
    PartiallyFilled,
    Matched,
    Canceled,
    CancelInFlight,
    CancelUnknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderEvent {
    PreparedCommitted,
    PlaceAccepted,
    Adopted,
    Partial(Qty),
    Full(Qty),
    Canceled(Option<Qty>),
    Inconclusive,
    BoundExhausted,
    CancelCommitted,
    CancelReplyLost,
    OperatorReleased,
}
