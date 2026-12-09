//! One-leg source decisions. Call Up then apply its result before evaluating Down.
//! Proposals do not own funds or prove fills; see docs/STRATEGY_PORT.md.
mod btc5_hedge;
mod maker;
mod paired_opening;
mod paired_opening_risk;
mod paper_mm;
mod taker;
use super::{sub, Error, Outcome, Result, SCALE};
pub use btc5_hedge::{
    assess_btc5_share_hedge, btc5_share_hedge, HedgeAsk, HedgeAssessment, HedgeBlock, HedgeDepth,
    HedgeParams, HedgeQuote,
};
pub use maker::{maker, MakerDecision, MakerParams, MakerQuote};
pub use paired_opening::{btc5_opening_prices, btc5_opening_prices_with_cost_cap, OpeningPrices};
pub use paired_opening_risk::{
    size_btc5_opening, OpeningLimits, OpeningMarket, OpeningReservation, OpeningSize,
};
pub use paper_mm::{
    paper_mm_signal, paper_mm_signal_with_reason, paper_mm_unit_cost, PaperMmLane, PaperMmProfile,
    PaperMmStrategy, WVM_START_MS,
};
pub use taker::{taker, PendingTake, TakeProposal, TakerDecision, TakerParams};
pub const LATENCY_MS: u64 = 250;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Context {
    pub market: u64,
    pub outcome: Outcome,
    pub now_ms: u64,
    /// Shrunk Up probability, also supplied unchanged when evaluating Down.
    pub fair_value_ppt: Option<i64>,
    pub fair_value_at_ms: u64,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Book {
    pub bid_pips: Option<u32>,
    pub ask_pips: Option<u32>,
    pub bid_size_micros: Option<i64>,
    pub ask_size_micros: Option<i64>,
    pub depth_at_ms: Option<u64>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cancel {
    pub id: u64,
    pub ready_ms: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    InvalidFv,
    MissingBook,
    PriceOrEdge,
    StaleDepth,
    RiskLimit,
    Quoted,
    CancelPending,
    AlreadyTaken,
    LatencyWait,
    MissingAsk,
    InsufficientEdge,
    SubmittedPending,
    FokFailed,
    FokProposed,
}
impl Context {
    fn fair_value(self) -> Result<Option<i128>> {
        let Some(p) = self.fair_value_ppt else {
            return Ok(None);
        };
        if !(0..=SCALE).contains(&i128::from(p)) {
            return Err(Error::Range);
        }
        if self.now_ms < self.fair_value_at_ms
            || self.now_ms.saturating_sub(self.fair_value_at_ms) > 10_000
        {
            return Ok(None);
        }
        Ok(Some(if self.outcome == Outcome::Up {
            i128::from(p)
        } else {
            sub(SCALE, i128::from(p))?
        }))
    }
    fn cancel(self, id: Option<u64>) -> Result<Option<Cancel>> {
        id.map(|id| {
            Ok(Cancel {
                id,
                ready_ms: self.now_ms.checked_add(LATENCY_MS).ok_or(Error::Overflow)?,
            })
        })
        .transpose()
    }
}
impl Book {
    fn check(self) -> Result<()> {
        if [self.bid_pips, self.ask_pips]
            .into_iter()
            .flatten()
            .any(|p| !(1..10000).contains(&p))
            || self
                .bid_pips
                .zip(self.ask_pips)
                .is_some_and(|(bid, ask)| bid >= ask)
            || [self.bid_size_micros, self.ask_size_micros]
                .into_iter()
                .flatten()
                .any(|n| n < 0)
        {
            return Err(Error::Range);
        }
        Ok(())
    }
    pub(crate) fn fresh(self, now_ms: u64) -> bool {
        self.depth_at_ms
            .is_some_and(|at| at <= now_ms && now_ms.saturating_sub(at) <= 2000)
    }
}
