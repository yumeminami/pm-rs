//! Public metadata acquisition and normalization. See ENGINE_SLICE, Market metadata.
//! This edge owns external schemas; core rules receive typed, explicit facts.
#![forbid(unsafe_code)]

mod binance;
mod book;
mod book_parse;
pub mod book_snapshot;
pub mod gamma;
mod http;
mod lifecycle;
#[cfg(unix)]
mod manager;
mod market;
pub mod outcome_venues;
mod paper_resolution;
mod parse;
#[cfg(feature = "market-stream")]
pub mod public_probe;
mod reader;
mod reference;
mod reference_source;
#[cfg(feature = "market-stream")]
pub mod spot_stream;
mod stream_config;
pub use reference_source::ReferenceConfig;
pub use stream_config::StreamConfig;
#[cfg(feature = "reference-stream")]
mod reference_stream;
pub use reference::{
    reference_micros, ReferenceChannel, ReferenceFact, ReferenceFault, ReferenceFrame,
    ReferenceParser, ReferencePoint, ReferenceSymbol, ReferenceTracker, AUTH_RID, PING_RID,
    REFERENCE_FRAME_LIMIT, REFERENCE_POINT_LIMIT,
};
#[cfg(feature = "reference-stream")]
pub use reference_stream::{
    ReferenceCredentials, ReferenceDelivery, ReferenceStatus, ReferenceStream,
};
#[cfg(feature = "market-stream")]
mod stream;
mod stream_proxy;
#[cfg(feature = "market-stream")]
mod ws;
pub use binance::{BinanceHistory, BinancePoint, BinanceSymbol};
pub use book::{BookBinding, BookSummary, BookTracker, MarketFact, StreamEvent, FRAME_LIMIT};
pub use lifecycle::{
    discover_market, parse_market_resolution, parse_resolution, LifecycleClient, LifecycleReply,
    LifecycleRequest, Resolution,
};
#[cfg(unix)]
pub use manager::{ManagerBook, ManagerDepth, ManagerFeed, ManagerMarket, ManagerSeries};
pub use market::{MarketBinding, MarketData, MarketFault, MarketObservation, Route, BODY_LIMIT};
pub use paper_resolution::{paper_market_outcome, PaperMarketOutcome};
pub use parse::parse_market;
pub use reader::{MarketClient, MarketRead};
#[cfg(feature = "market-stream")]
pub use stream::{ConnectionStatus, Delivery, MarketStream};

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
