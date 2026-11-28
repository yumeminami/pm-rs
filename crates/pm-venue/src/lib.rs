//! Venue parsing boundaries. Gross execution evidence is not settled money.
//! These functions perform no I/O; callers retain original response bytes.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
#![forbid(unsafe_code)]

mod trades;
pub use trades::{parse_trades, ExpectedOrder, GrossFill, TradePage};
mod receipts;
mod rpc;
pub use receipts::{
    verify_receipt, ConfirmedReceipt, ExpectedReceipt, ReceiptEvidence, ReceiptReading,
    CTF_EXCHANGE, NEG_RISK_EXCHANGE, ORDER_FILLED_TOPIC,
};
pub use rpc::fetch_receipt;

#[derive(Debug)]
pub enum Error {
    Json(serde_json::Error),
    Field(&'static str),
    Transport(&'static str),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

fn require(condition: bool, field: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::Field(field))
    }
}
