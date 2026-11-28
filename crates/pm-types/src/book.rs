//! Deterministic snapshot/delta book. See docs/MARKET_STREAM.md.
//! The caller supplies ordering/time; no source schema or live authority lives here.
use crate::{Price, Qty, Side};
use alloc::collections::BTreeMap;

pub const BOOK_SIDE_LIMIT: usize = 1024;
pub type BookLevel = (Price, Qty);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BookUpdate {
    pub side: Side,
    pub price: Price,
    pub size_micros: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookError {
    SnapshotRequired,
    Timestamp,
    Level,
    Duplicate,
    Capacity,
    Crossed,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DepthBook {
    bids: BTreeMap<Price, Qty>,
    asks: BTreeMap<Price, Qty>,
    timestamp_ms: Option<u64>,
}
impl DepthBook {
    pub fn timestamp_ms(&self) -> Option<u64> {
        self.timestamp_ms
    }
    pub fn bids(&self) -> impl DoubleEndedIterator<Item = BookLevel> + '_ {
        self.bids.iter().map(|(p, q)| (*p, *q))
    }
    pub fn asks(&self) -> impl DoubleEndedIterator<Item = BookLevel> + '_ {
        self.asks.iter().map(|(p, q)| (*p, *q))
    }
    pub fn best_bid(&self) -> Option<BookLevel> {
        self.bids.last_key_value().map(|(p, q)| (*p, *q))
    }
    pub fn best_ask(&self) -> Option<BookLevel> {
        self.asks.first_key_value().map(|(p, q)| (*p, *q))
    }
    fn time(&self, at: u64) -> Result<(), BookError> {
        if at == 0 || self.timestamp_ms.is_some_and(|old| at < old) {
            return Err(BookError::Timestamp);
        }
        Ok(())
    }
    fn valid(&self) -> Result<(), BookError> {
        if self.bids.len() > BOOK_SIDE_LIMIT || self.asks.len() > BOOK_SIDE_LIMIT {
            return Err(BookError::Capacity);
        }
        if self
            .best_bid()
            .zip(self.best_ask())
            .is_some_and(|(b, a)| b.0 >= a.0)
        {
            return Err(BookError::Crossed);
        }
        Ok(())
    }
    pub fn snapshot(
        &mut self,
        at: u64,
        bids: &[BookLevel],
        asks: &[BookLevel],
    ) -> Result<(), BookError> {
        self.time(at)?;
        if bids.len() > BOOK_SIDE_LIMIT || asks.len() > BOOK_SIDE_LIMIT {
            return Err(BookError::Capacity);
        }
        let mut next = Self {
            timestamp_ms: Some(at),
            ..Self::default()
        };
        for (levels, side) in [(bids, &mut next.bids), (asks, &mut next.asks)] {
            for (price, size) in levels {
                price.validate().map_err(|_| BookError::Level)?;
                if side.insert(*price, *size).is_some() {
                    return Err(BookError::Duplicate);
                }
            }
        }
        next.valid()?;
        *self = next;
        Ok(())
    }
    pub fn changes(&mut self, at: u64, updates: &[BookUpdate]) -> Result<(), BookError> {
        if self.timestamp_ms.is_none() {
            return Err(BookError::SnapshotRequired);
        }
        self.time(at)?;
        if updates.len() > BOOK_SIDE_LIMIT {
            return Err(BookError::Capacity);
        }
        let mut next = self.clone();
        for update in updates {
            update.price.validate().map_err(|_| BookError::Level)?;
            let levels = match update.side {
                Side::Buy => &mut next.bids,
                Side::Sell => &mut next.asks,
            };
            if update.size_micros == 0 {
                levels.remove(&update.price);
            } else {
                let size = Qty::new(update.size_micros).map_err(|_| BookError::Level)?;
                levels.insert(update.price, size);
            }
        }
        next.timestamp_ms = Some(at);
        next.valid()?;
        *self = next;
        Ok(())
    }
}
