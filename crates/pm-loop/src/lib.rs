//! Job: Define the core interfaces for the quoting loop.
//! Why: Waiting for paired_book_coverage stalled decisions on fresh books.
//! Guarantees: Time and market observations enter as values.
//! Failure: Callers stop quoting on errors and reconcile uncertain sends.
//! Rejected: Waiting for settlement on the quote path.
//! Design: DESIGN.md section 14.1

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;
/// Program shell settings and startup reporting.
pub mod config;
/// Shared loop errors.
pub mod error;
/// Queue simulation and fill evaluation.
pub mod fillmodel;
/// Stage timing and latency summaries.
pub mod latency;
/// Latest book and reference observations.
pub mod latest;
/// Order and settlement accounting.
pub mod ledger;
/// Inventory-aware target quotes.
pub mod pricing;
/// Record durability and replay.
pub mod record;
/// Scoped batch routing.
pub mod router;
