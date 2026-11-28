//! Durable, explicitly simulated execution. No live account authority is created.
mod accounting;
mod config;
mod owner;
mod state;
#[cfg(test)]
mod tests;
use crate::{Error, Result};
pub use owner::run;
fn sim<T>(value: pm_oms::sim::Result<T>) -> Result<T> {
    value.map_err(|_| Error::Invalid("paper matching invariant"))
}
fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("paper time overflow"))
}
