//! Pure core owns Price, Qty, OrderKey and time values for deterministic replay.
//! Fixed-point arithmetic preserves exact units. Callers supply time explicitly.
//! PlaceOrder and CancelOrder distinguish the operations covered by SendPermit.
//! Reject invalid external values. Floating-point prices and ambient clocks would
//! make rounding or replay depend on the host. This layer must never perform I/O.
//!
//! See DESIGN.md §3, "Fixed-point types in pm-types (slice C)".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;
