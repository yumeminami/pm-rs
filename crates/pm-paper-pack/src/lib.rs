//! Run and audit a strategy-only paper account pack. This program owns
//! persistence and resource limits. Rejected: sharing an execution engine.
mod cards;
pub mod config;
pub mod guard;
pub mod journal;
#[cfg(feature = "live")]
pub mod live;
pub mod registry;
pub mod replay;
pub mod runner;
pub mod summary;
mod wire;

use std::io;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
