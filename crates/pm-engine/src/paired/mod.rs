//! Recorded-input, unsigned shared-account strategy execution. No live authority.
//! A single owner commits concrete decisions before exposing their effects.
mod archive;
mod archive_io;
mod archive_store;
#[cfg(test)]
mod archive_tests;
mod config;
mod cycle;
#[cfg(feature = "paired-stream")]
mod cycle_service;
#[cfg(test)]
mod cycle_tests;
mod decisions;
mod execution;
mod owner;
#[cfg(test)]
mod parameter_tests;
mod parameters;
mod retention;
#[cfg(test)]
mod retention_tests;
#[cfg(feature = "paired-stream")]
mod service;
#[cfg(feature = "paired-stream")]
mod service_clock;
#[cfg(test)]
mod source_tests;
mod sources;
mod state;
#[cfg(test)]
mod tests;
use crate::{Error, Result};
pub use owner::run;
fn sim<T>(r: pm_oms::sim::Result<T>) -> Result<T> {
    r.map_err(|_| Error::Invalid("paired matcher error"))
}
fn policy<T>(r: pm_oms::strategy::Result<T>) -> Result<T> {
    r.map_err(|_| Error::Invalid("paired policy contract"))
}
fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("paired clock/id overflow"))
}
fn plus(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("paired money overflow"))
}
fn minus(a: i64, b: i64) -> Result<i64> {
    a.checked_sub(b)
        .ok_or(Error::Invalid("paired money overflow"))
}
