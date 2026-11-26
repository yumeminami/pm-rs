//! Pure core owns Price, Qty, OrderKey and time values for deterministic replay.
//! Fixed-point arithmetic preserves exact units. Callers supply time explicitly.
//! PlaceOrder and CancelOrder distinguish the operations covered by SendPermit.
//! Reject invalid external values. Floating-point prices and ambient clocks would
//! make rounding or replay depend on the host. This layer must never perform I/O.
//!
//! M0 skeleton: implementation arrives in the PRs listed in DESIGN.md / LOG_FORMAT.md

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;
