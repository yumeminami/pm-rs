//! Venue parsing boundaries. Gross execution evidence is not settled money.
//! These functions perform no I/O; callers retain original response bytes.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
#![forbid(unsafe_code)]

mod trades;
pub use trades::{parse_trades, ExpectedOrder, GrossFill, TradePage};

#[derive(Debug)]
pub enum Error {
    Json(serde_json::Error),
    Field(&'static str),
}
pub type Result<T> = std::result::Result<T, Error>;

fn require(condition: bool, field: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::Field(field))
    }
}
