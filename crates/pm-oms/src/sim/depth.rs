//! Counterfactual depletion survives unchanged source levels; source growth adds only growth.
//! The enclosing matcher clones before changing this state. See docs/PAPER_EXECUTION.md.
use super::{Error, Result};
use alloc::{collections::BTreeMap, vec::Vec};
use pm_types::{DepthBook, Price, Side, TypesError};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Depth {
    pub(super) observed: DepthBook,
    bids: BTreeMap<Price, i64>,
    asks: BTreeMap<Price, i64>,
}
impl Depth {
    pub(super) fn displayed(&self, side: Side, price: Price) -> i64 {
        let level = if side == Side::Buy {
            self.observed.bids().find(|(p, _)| *p == price)
        } else {
            self.observed.asks().find(|(p, _)| *p == price)
        };
        level.map_or(0, |(_, q)| q.micros())
    }
    pub(super) fn observe(&mut self, book: &DepthBook) -> Result<Vec<(Side, Price, i64)>> {
        if book.timestamp_ms().is_none()
            || self
                .observed
                .timestamp_ms()
                .zip(book.timestamp_ms())
                .is_some_and(|(old, new)| new < old)
        {
            return Err(Error::BookRequired);
        }
        let mut changes = Vec::new();
        for (side, old, new, remaining) in [
            (
                Side::Buy,
                self.observed.bids().collect::<Vec<_>>(),
                book.bids().collect::<Vec<_>>(),
                &mut self.bids,
            ),
            (
                Side::Sell,
                self.observed.asks().collect::<Vec<_>>(),
                book.asks().collect::<Vec<_>>(),
                &mut self.asks,
            ),
        ] {
            let old: BTreeMap<_, _> = old.into_iter().map(|(p, q)| (p, q.micros())).collect();
            let mut next = BTreeMap::new();
            for (price, size) in new {
                let previous = old.get(&price).copied().unwrap_or(0);
                let increase = size.micros().saturating_sub(previous).max(0);
                let available = remaining
                    .get(&price)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(increase)
                    .ok_or(TypesError::Overflow)?
                    .min(size.micros());
                next.insert(price, available);
                if increase > 0 {
                    changes.push((side, price, increase));
                }
            }
            *remaining = next;
        }
        self.observed = book.clone();
        Ok(changes)
    }
    pub(super) fn opposite(&self, incoming: Side) -> Vec<(Price, i64)> {
        if incoming == Side::Buy {
            self.asks.iter().map(|(p, q)| (*p, *q)).collect()
        } else {
            self.bids.iter().rev().map(|(p, q)| (*p, *q)).collect()
        }
    }
    pub(super) fn consume(&mut self, incoming: Side, price: Price, quantity: i64) -> Result<()> {
        let side = if incoming == Side::Buy {
            &mut self.asks
        } else {
            &mut self.bids
        };
        let current = side.get_mut(&price).ok_or(Error::BookRequired)?;
        *current = current
            .checked_sub(quantity)
            .filter(|n| *n >= 0)
            .ok_or(TypesError::OutOfRange)?;
        Ok(())
    }
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend(self.observed.timestamp_ms().unwrap_or(0).to_le_bytes());
        for (levels, available) in [
            (self.observed.bids().collect::<Vec<_>>(), &self.bids),
            (self.observed.asks().collect::<Vec<_>>(), &self.asks),
        ] {
            super::length(out, levels.len())?;
            for (price, qty) in levels {
                out.extend(price.pips().to_le_bytes());
                out.extend(qty.micros().to_le_bytes());
                out.extend(available.get(&price).copied().unwrap_or(0).to_le_bytes());
            }
        }
        Ok(())
    }
}
