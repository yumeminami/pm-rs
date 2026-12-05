//! Source-pinned strategy components, not a complete portfolio/runtime yet.
//! See docs/STRATEGY_PORT.md for contracts and the interim package boundary.
mod math;
mod model;
mod paper_signals;
mod policy;
mod portfolio;
pub use model::{fair_value, shrink, Model, Point};
pub use paper_signals::{
    ask_v3, bosona_g2, hydrogen_v2, AskProfile, PaperAction, PaperLeg, PaperRole, PaperSignal,
};
pub use policy::*;
pub use portfolio::{payout_room, room, Limits, Outcome, Portfolio, Position, Reservation};
pub const SCALE: i128 = 1_000_000_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Overflow,
    Range,
    HistoryBound,
    Reference,
    Spot,
    SigmaSamples,
    SigmaGap,
    SigmaStale,
    ZeroVolatility,
    IntegralCoverage,
    PortfolioBound,
    PortfolioIdentity,
}
pub type Result<T> = core::result::Result<T, Error>;
fn div(a: i128, b: i128) -> Result<i128> {
    a.checked_div(b).ok_or(Error::Overflow)
}
fn mul(a: i128, b: i128) -> Result<i128> {
    a.checked_mul(b).ok_or(Error::Overflow)
}
fn add(a: i128, b: i128) -> Result<i128> {
    a.checked_add(b).ok_or(Error::Overflow)
}
fn sub(a: i128, b: i128) -> Result<i128> {
    a.checked_sub(b).ok_or(Error::Overflow)
}
fn scaled_mul(a: i128, b: i128) -> Result<i128> {
    div(mul(a, b)?, SCALE)
}
