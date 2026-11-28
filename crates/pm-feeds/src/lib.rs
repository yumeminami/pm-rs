//! Public metadata acquisition and normalization. See ENGINE_SLICE, Market metadata.
//! This edge owns external schemas; core rules receive typed, explicit facts.
#![forbid(unsafe_code)]

mod http;
mod market;
mod parse;
mod reader;
pub use market::{MarketBinding, MarketData, MarketFault, MarketObservation, Route, BODY_LIMIT};
pub use parse::parse_market;
pub use reader::{MarketClient, MarketRead};

#[derive(Debug)]
pub enum Error {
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
fn require(ok: bool, why: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::Field(why))
    }
}
