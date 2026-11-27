//! Independent localhost CLOB for crash-recovery tests. The process owns venue state.
pub mod api;
pub mod auth;
pub mod hash;
pub mod http;
mod json;
pub mod knobs;
pub mod log;
mod numbers;
pub mod state;

pub use hash::{Domain, Order};

/// Failure at a mock exchange boundary.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Snapshot(String, Box<Error>),
    Auth,
    StateLocked,
    Framing(String, String, Option<String>),
    BadRequest,
    Duplicate(String),
    NotFound(String),
}

/// Result of a mock exchange operation.
pub type Result<T> = std::result::Result<T, Error>;

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
