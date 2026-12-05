//! Validate bounded full-depth snapshots and track account-local consumed depth.
//! Identical quotes preserve consumption. Invalid books fail at construction.
//! Rejected: feeding a simulated execution back into the public book.
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use pm_types::Price;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Level {
    pub price: Price,
    pub size_micros: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Book {
    bids: Vec<Level>,
    asks: Vec<Level>,
}

impl Book {
    pub fn new(bids: Vec<Level>, asks: Vec<Level>) -> Option<Self> {
        (valid(&bids, false) && valid(&asks, true)).then_some(Self { bids, asks })
    }
    pub fn bids(&self) -> &[Level] {
        &self.bids
    }
    pub fn asks(&self) -> &[Level] {
        &self.asks
    }
    pub fn best_bid(&self) -> Option<u32> {
        self.bids.first().map(|l| l.price.pips())
    }
    pub fn best_ask(&self) -> Option<u32> {
        self.asks.first().map(|l| l.price.pips())
    }
}

fn valid(levels: &[Level], ascending: bool) -> bool {
    let mut previous = None;
    levels.len() < 10_000
        && levels.iter().all(|level| {
            let p = level.price.pips();
            let valid = p > 0
                && p < 10_000
                && level.size_micros > 0
                && previous.is_none_or(|prev| if ascending { prev < p } else { prev > p });
            previous = Some(p);
            valid
        })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShadowDepth {
    used: BTreeMap<u32, i64>,
    fraction_ppm: i64,
}

impl Default for ShadowDepth {
    fn default() -> Self {
        Self::new(1_000_000)
    }
}

impl ShadowDepth {
    pub fn new(fraction_ppm: i64) -> Self {
        Self {
            used: BTreeMap::new(),
            fraction_ppm,
        }
    }

    pub fn refresh(&mut self, book: &Book) {
        let fraction = self.fraction_ppm;
        self.used.retain(|price, used| {
            let Some(level) = book.asks().iter().find(|l| l.price.pips() == *price) else {
                return false;
            };
            *used = (*used).min(scaled(level.size_micros, fraction).unwrap_or_default());
            true
        });
    }
    pub fn available(&self, level: Level) -> Option<i64> {
        scaled(level.size_micros, self.fraction_ppm)?.checked_sub(
            self.used
                .get(&level.price.pips())
                .copied()
                .unwrap_or_default(),
        )
    }
    pub fn consume(&mut self, price_pips: u32, shares: i64) -> Option<()> {
        if shares <= 0 || !(1..10_000).contains(&price_pips) {
            return None;
        }
        let used = self.used.entry(price_pips).or_default();
        *used = used.checked_add(shares)?;
        Some(())
    }
}

fn scaled(size: i64, fraction: i64) -> Option<i64> {
    i64::try_from(
        i128::from(size)
            .checked_mul(i128::from(fraction))?
            .checked_div(1_000_000)?,
    )
    .ok()
}
