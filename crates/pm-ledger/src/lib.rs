//! Fold booked fills to recover cash and inventory for one instrument.
//! Count each trade once. Reject arithmetic errors before changing either balance.
//! Rejected: a separate durable ledger.
//! See DESIGN.md §3, "Slice D: pm-oms, pm-risk and pm-ledger".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use pm_types::{Micros, Qty};

// The design scaffold has no methods that read these private fields yet.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ledger {
    cash: Micros,
    inventory: Option<Qty>,
}
