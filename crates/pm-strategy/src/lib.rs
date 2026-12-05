//! Simulate isolated paper strategies from explicit events. Pure replay gives
//! deterministic decisions and accounting. Invariant errors stop the affected
//! account. Rejected: shared execution balances or runtime I/O in core.

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

pub mod account;
pub mod book;
pub mod event;
pub mod fee;
pub mod fill;
pub mod fixed;
pub mod market;
pub mod pack;
mod phi_table;
pub mod strategies;
pub mod strategy;

pub use account::{Account, AccountVariant, Record, Registration, RiskCard};
pub use event::*;
pub use market::{Ctx, Market};
pub use pack::{Pack, ShadowFlags};
pub use strategy::*;
