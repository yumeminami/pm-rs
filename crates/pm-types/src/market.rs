//! Explicit instrument rules; external schema and clocks stay at the edge.
use crate::{price_on_market_tick, InstrumentId, Price, Qty, TypesError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketMeta {
    pub instrument: InstrumentId,
    pub tick: Price,
    pub minimum: Qty,
    pub start_ns: u64,
    pub end_ns: u64,
    pub closed_at_ns: Option<u64>,
    pub active: bool,
    pub accepting: bool,
    pub order_book: bool,
    pub closed: bool,
}
impl MarketMeta {
    pub fn validate(self) -> Result<(), TypesError> {
        price_on_market_tick(self.tick, self.tick)?;
        self.minimum.validate_order_size()?;
        if self.start_ns == 0 || self.end_ns <= self.start_ns || self.closed_at_ns == Some(0) {
            return Err(TypesError::OutOfRange);
        }
        Ok(())
    }
}
