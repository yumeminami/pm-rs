//! Independent localhost CLOB for crash-recovery tests. The process owns venue state.
pub mod api;
pub mod auth;
pub mod hash;
pub mod http;
pub mod log;
pub mod state;

pub use hash::{Domain, Order};

/// Failure at a mock exchange boundary.
#[derive(Debug)]
pub enum Error {
    /// The design skeleton has no implementation for this operation yet.
    NotImplemented,
}

/// Result of a mock exchange operation.
pub type Result<T> = std::result::Result<T, Error>;
