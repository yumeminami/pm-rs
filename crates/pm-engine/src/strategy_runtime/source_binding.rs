//! Public source identities shared by paper and authenticated strategy owners.
use super::config::{Config, Leg, Symbol};
use crate::{require, Error, Result};
use pm_feeds::{BookBinding, ReferenceSymbol, ReferenceTracker};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedBinding {
    pub market: u64,
    pub leg: Leg,
    pub book: BookBinding,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bindings {
    pub version: u8,
    pub reference_provider: [u8; 32],
    pub symbols: Vec<ReferenceSymbol>,
    pub books: Vec<PairedBinding>,
}
pub fn symbol(s: ReferenceSymbol) -> Symbol {
    match s {
        ReferenceSymbol::Btc => Symbol::Btc,
        ReferenceSymbol::Eth => Symbol::Eth,
    }
}
#[cfg(feature = "auto-strategy")]
pub(crate) fn binance_btc_provider() -> [u8; 32] {
    pm_codec::sha256(b"binance-btcusdt-spot-closed-1s-v1")
}
impl Bindings {
    pub fn check_mode(&self, config: &Config, cycle: bool) -> Result<()> {
        require(
            self.version == 1
                && self.reference_provider != [0; 32]
                && (cycle || !self.books.is_empty())
                && self.books.len() <= 16,
            "paired source binding bounds",
        )?;
        ReferenceTracker::new(&self.symbols)
            .map_err(|_| Error::Invalid("paired reference symbols"))?;
        let mut keys = BTreeSet::new();
        let mut symbols = BTreeSet::new();
        for b in &self.books {
            b.book.validate()?;
            let m = config
                .markets
                .iter()
                .find(|m| m.id == b.market)
                .ok_or(Error::Invalid("paired source market"))?;
            require(
                b.book.version == 2
                    && b.book.instrument == m.token(b.leg)?.bytes()
                    && keys.insert((b.market, b.leg == Leg::Up)),
                "paired source instrument/duplicate",
            )?;
            symbols.insert(m.symbol);
        }
        for b in &self.books {
            require(
                self.books.iter().any(|other| {
                    other.market == b.market
                        && other.leg != b.leg
                        && other.book.condition == b.book.condition
                }),
                "paired source requires both outcomes of same condition",
            )?;
        }
        require(
            if cycle {
                symbols.is_subset(&self.symbols.iter().map(|s| symbol(*s)).collect())
            } else {
                symbols == self.symbols.iter().map(|s| symbol(*s)).collect()
            },
            "paired reference scope",
        )
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub generation: u64,
    pub online: bool,
    pub fault: Option<String>,
}
