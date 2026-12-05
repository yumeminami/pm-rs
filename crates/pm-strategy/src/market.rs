//! Hold bounded public inputs once per pack. Immutable contexts expose only
//! observable data. Invalid or late inputs are ignored. Rejected: copying
//! market history into each account.
use crate::{
    book::Book,
    event::*,
    fixed::{isqrt, ln_ratio},
};
use alloc::{
    collections::{BTreeMap, VecDeque},
    vec::Vec,
};

const MAX_WINDOWS: usize = 8;
const PRINT_LIMIT: usize = 8192;
const SPOT_LIMIT: usize = 3600;

#[derive(Default)]
pub struct Market {
    at_ms: u64,
    windows: BTreeMap<WindowId, Window>,
    books: BTreeMap<TokenId, (u64, Book)>,
    prints: BTreeMap<TokenId, VecDeque<Print>>,
    last_buy: BTreeMap<TokenId, Print>,
    spots: BTreeMap<Asset, VecDeque<(u64, i64)>>,
    retired: BTreeMap<Asset, u64>,
}

pub type Ctx = Market;

impl Market {
    pub fn at_ms(&self) -> u64 {
        self.at_ms
    }
    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }
    pub fn for_token(&self, token: TokenId) -> Option<&Window> {
        self.windows.values().find(|w| w.other(token).is_some())
    }
    pub fn book(&self, token: TokenId) -> Option<&(u64, Book)> {
        self.books.get(&token)
    }
    pub fn elapsed(&self, window: WindowId) -> Option<u64> {
        self.at_ms.checked_div(1000)?.checked_sub(window.t0_s)
    }
    pub fn prints(&self, token: TokenId) -> impl Iterator<Item = &Print> {
        self.prints.get(&token).into_iter().flatten()
    }
    pub fn last_buy(&self, token: TokenId) -> Option<&Print> {
        self.last_buy
            .get(&token)
            .filter(|p| p.at_ms > self.at_ms.saturating_sub(10_000) || self.at_ms < 10_000)
    }
    pub fn spot_history(&self, asset: Asset) -> impl DoubleEndedIterator<Item = &(u64, i64)> {
        self.spots.get(&asset).into_iter().flatten()
    }
    pub fn latest_spot(&self, asset: Asset) -> Option<i64> {
        self.spot_history(asset)
            .next_back()
            .map(|&(_, price)| price)
    }
    pub fn sigma_ppb(&self, asset: Asset) -> Option<u128> {
        let mut closes = self.spot_history(asset).rev().take(300);
        let (mut at, mut price) = *closes.next()?;
        let mut squares = 0_u128;
        let mut count = 0_u128;
        for &(older, old_price) in closes {
            if at.checked_sub(older)? != 1000 {
                break;
            }
            let r = u128::from(ln_ratio(price, old_price)?.unsigned_abs());
            squares = squares.checked_add(r.checked_mul(r)?)?;
            count = count.checked_add(1)?;
            (at, price) = (older, old_price);
        }
        if count < 119 {
            return None;
        }
        Some(isqrt(squares.checked_div(count)?))
    }

    pub(crate) fn apply(&mut self, event: &Event) -> bool {
        if event.at_ms() < self.at_ms {
            return false;
        }
        self.at_ms = event.at_ms();
        for ring in self.prints.values_mut() {
            while ring
                .front()
                .is_some_and(|p| self.at_ms.saturating_sub(p.at_ms) >= 60_000)
            {
                ring.pop_front();
            }
        }
        match *event {
            Event::WindowOpen { window, .. } => self.open(window),
            Event::StrikeKnown {
                window, k_micros, ..
            } => {
                if k_micros <= 0 {
                    return false;
                }
                let Some(w) = self.windows.get_mut(&window) else {
                    return false;
                };
                w.k_micros = Some(k_micros);
                true
            }
            Event::Book {
                token, ref book, ..
            } => {
                if self.for_token(token).is_none() {
                    return false;
                }
                self.books.insert(token, (self.at_ms, book.clone()));
                true
            }
            Event::Print(print) => self.add_print(print),
            Event::Spot {
                asset,
                close_ms,
                price_micros,
                ..
            } => self.add_spot(asset, close_ms, price_micros),
            Event::FeedGap { gap, .. } => {
                for token in self.gap_tokens(gap) {
                    self.books.remove(&token);
                    self.prints.remove(&token);
                    self.last_buy.remove(&token);
                }
                if let Gap::Asset(asset) = gap {
                    self.spots.remove(&asset);
                }
                true
            }
            _ => true,
        }
    }

    pub(crate) fn gap_tokens(&self, gap: Gap) -> Vec<TokenId> {
        match gap {
            Gap::Token(token) => alloc::vec![token],
            Gap::Asset(asset) => self
                .windows
                .values()
                .filter(|w| w.id.asset == asset)
                .flat_map(|w| [w.up, w.down])
                .collect(),
        }
    }

    fn open(&mut self, w: Window) -> bool {
        if w.up == w.down
            || self.for_token(w.up).is_some()
            || self.for_token(w.down).is_some()
            || self.windows.contains_key(&w.id)
            || self
                .retired
                .get(&w.id.asset)
                .is_some_and(|t| w.id.t0_s <= *t)
            || w.len_s != 300
            || w.tick_pips == 0
            || w.tick_pips >= 10_000
            || w.min_size_micros <= 0
            || w.fee_rate_ppm > 1_000_000
            || w.time_ms(330).is_none()
            || w.k_micros.is_some_and(|k| k <= 0)
        {
            return false;
        }
        if self.windows.len() >= MAX_WINDOWS {
            let Some(id) = self
                .windows
                .values()
                .filter(|old| old.time_ms(330).is_some_and(|end| self.at_ms >= end))
                .min_by_key(|old| old.id.t0_s)
                .map(|old| old.id)
            else {
                return false;
            };
            self.retire(id);
        }
        self.windows.insert(w.id, w);
        true
    }

    fn add_print(&mut self, print: Print) -> bool {
        if self.for_token(print.token).is_none()
            || print.size_micros <= 0
            || !(1..10_000).contains(&print.price_pips)
        {
            return false;
        }
        if print.side == TakerSide::Buy {
            self.last_buy.insert(print.token, print);
        }
        let ring = self.prints.entry(print.token).or_default();
        if ring.len() == PRINT_LIMIT {
            ring.pop_front();
        }
        ring.push_back(print);
        true
    }

    fn add_spot(&mut self, asset: Asset, at: u64, price: i64) -> bool {
        let ring = self.spots.entry(asset).or_default();
        if price <= 0 || at > self.at_ms || ring.back().is_some_and(|(last, _)| *last >= at) {
            return false;
        }
        if ring.len() == SPOT_LIMIT {
            ring.pop_front();
        }
        ring.push_back((at, price));
        true
    }

    pub(crate) fn retire(&mut self, id: WindowId) {
        if let Some(w) = self.windows.remove(&id) {
            let t = self.retired.entry(id.asset).or_default();
            *t = (*t).max(id.t0_s);
            for token in [w.up, w.down] {
                self.books.remove(&token);
                self.prints.remove(&token);
                self.last_buy.remove(&token);
            }
        }
    }
}
