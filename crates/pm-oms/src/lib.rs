//! Order evidence determines whether an intent is still active.
//! Hold on ambiguous replies. Refuse duplicate preparation and adoption on mismatch.
//! Rejected: sending again when a lookup misses.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

use pm_types::{notional, Intent, Micros, Price, Qty, Side, TypesError};
mod market;
mod order;
mod submission;
pub use order::Order;
pub use submission::{check_order_options, Submission, SubmissionError};
pub mod sim;
pub mod strategy;
pub use market::{
    check_market, check_market_terms, check_market_window, send_lead_ns, MarketRejection,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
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
    Released,
    Rejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderEvent {
    PreparedCommitted,
    PlaceAccepted,
    PlaceRejected,
    Adopted,
    Partial(Qty),
    Full(Qty),
    Canceled(Option<Qty>),
    Inconclusive,
    BoundExhausted,
    CancelCommitted,
    CancelReplyLost,
    OperatorReleased,
    ExecutionReversed,
}

pub fn apply(
    state: Option<OrderState>,
    event: OrderEvent,
) -> Result<Option<OrderState>, TypesError> {
    use OrderEvent as E;
    use OrderState::*;
    let next = match (state, event) {
        (None, E::PreparedCommitted) => Unknown,
        (Some(Matched), E::ExecutionReversed) => Canceled,
        (Some(state), E::ExecutionReversed) => state,
        (Some(Unknown), E::PlaceAccepted) => Ack,
        (Some(Unknown), E::PlaceRejected) => Rejected,
        (Some(Unknown | UnknownHeld | CancelUnknown), E::Adopted) => Live,
        (None, E::Adopted) => return Err(TypesError::UnknownOrder),
        (_, E::Adopted | E::Inconclusive) => return Ok(state),
        (Some(Released), E::PreparedCommitted) => return Err(TypesError::InvalidTransition),
        (Some(Released), _) => Released,
        (Some(Unknown), E::BoundExhausted) => UnknownHeld,
        (Some(UnknownHeld), E::OperatorReleased) => Released,
        (Some(Unknown | UnknownHeld | Ack | Live | PartiallyFilled), E::Partial(_)) => {
            PartiallyFilled
        }
        (Some(Ack | Live | PartiallyFilled | CancelUnknown), E::CancelCommitted)
        | (Some(CancelInFlight), E::Partial(_)) => CancelInFlight,
        (Some(CancelUnknown), E::Partial(_)) => CancelUnknown,
        (Some(CancelInFlight), E::CancelReplyLost) => CancelUnknown,
        (
            Some(
                Unknown | UnknownHeld | Ack | Live | PartiallyFilled | CancelInFlight
                | CancelUnknown,
            ),
            E::Full(_),
        ) => Matched,
        (
            Some(
                Unknown | UnknownHeld | Ack | Live | PartiallyFilled | CancelInFlight
                | CancelUnknown,
            ),
            E::Canceled(_),
        ) => Canceled,
        _ => return Err(TypesError::InvalidTransition),
    };
    Ok(Some(next))
}

pub fn intent_amounts(intent: Intent) -> Result<(Micros, Micros), TypesError> {
    match intent.budget() {
        Some(b) => Ok((b.cash(), Micros::new(b.minimum_shares().micros()))),
        None => maker_taker_amounts(intent.side(), intent.price(), intent.signed_shares()),
    }
}

pub fn maker_taker_amounts(
    side: Side,
    price: Price,
    qty: Qty,
) -> Result<(Micros, Micros), TypesError> {
    let collateral = notional(price, qty)?;
    qty.validate_order_size()?;
    let shares = Micros::new(qty.micros());
    Ok(match side {
        Side::Buy => (collateral, shares),
        Side::Sell => (shares, collateral),
    })
}
