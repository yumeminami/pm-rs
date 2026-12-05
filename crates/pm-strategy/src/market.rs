//! Hold bounded public inputs once per pack. Immutable contexts expose only
//! observable data. Invalid or late inputs are ignored. Rejected: copying
//! market history into each account.
use crate::{book::Book, event::*};
use alloc::{
    collections::{BTreeMap, VecDeque},
    vec::Vec,
};

// Current and retiring windows on both horizons, plus two pre-open 5m windows.
const MAX_WINDOWS: usize = 10;
const PRINT_LIMIT: usize = 8192;
mod features;
pub use features::{Composite, Strike};

#[derive(Default)]
pub struct Market {
    at_ms: u64,
    sampled_ms: Option<u64>,
    clock_paused: bool,
    windows: BTreeMap<WindowId, Window>,
    books: BTreeMap<OutcomeId, (u64, Book)>,
    prints: BTreeMap<OutcomeId, VecDeque<Print>>,
    last_buy: BTreeMap<OutcomeId, Print>,
    spot: BTreeMap<Asset, features::Spot>,
    retired: BTreeMap<(Asset, u32), u64>,
    strikes: BTreeMap<WindowId, (i64, StrikeSource, u64)>,
    fees: BTreeMap<WindowId, (FeeSchedule, u64)>,
    fresh: BTreeMap<OutcomeId, bool>,
    verified: BTreeMap<OutcomeId, u64>,
    first_book: BTreeMap<OutcomeId, u64>,
    mid_history: BTreeMap<OutcomeId, VecDeque<(u64, u32)>>,
    gaps: BTreeMap<OutcomeId, bool>,
}

pub type Ctx = Market;

impl Market {
    pub fn clock_paused(&self) -> bool {
        self.clock_paused
    }

    pub fn at_ms(&self) -> u64 {
        self.at_ms
    }
    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }
    pub fn for_token(&self, token: OutcomeId) -> Option<&Window> {
        self.windows.values().find(|w| w.other(token).is_some())
    }
    pub fn book(&self, token: OutcomeId) -> Option<&(u64, Book)> {
        self.books.get(&token)
    }
    pub fn elapsed(&self, window: WindowId) -> Option<u64> {
        self.at_ms.checked_div(1000)?.checked_sub(window.t0_s)
    }
    pub fn prints(&self, token: OutcomeId) -> impl Iterator<Item = &Print> {
        self.prints.get(&token).into_iter().flatten()
    }
    pub fn last_buy(&self, token: OutcomeId) -> Option<&Print> {
        self.last_buy
            .get(&token)
            .filter(|p| p.at_ms > self.at_ms.saturating_sub(10_000) || self.at_ms < 10_000)
    }
    pub(crate) fn apply(&mut self, event: &Event) -> bool {
        if event.at_ms() < self.at_ms {
            return false;
        }
        self.sample_before(event.at_ms());
        self.health_before(event.at_ms());
        self.at_ms = event.at_ms();
        let result = self.apply_event(event);
        self.update_health();
        if matches!(event, Event::Tick { .. }) && self.at_ms.checked_rem(1000) == Some(0) {
            self.sample(self.at_ms);
        }
        result
    }

    fn apply_event(&mut self, event: &Event) -> bool {
        for ring in self.prints.values_mut() {
            while ring
                .front()
                .is_some_and(|p| self.at_ms.saturating_sub(p.at_ms) >= 60_000)
            {
                ring.pop_front();
            }
        }
        match *event {
            Event::ClockSkew { abs_skew_ms, .. } => {
                self.clock_paused = abs_skew_ms > 2000;
                true
            }
            Event::WindowOpen { window, .. } => self.open(window),
            Event::StrikeKnown {
                window,
                k_micros,
                source,
                ..
            } => self.update_strike(window, k_micros, source),
            Event::FeeSchedule {
                window,
                rate_ppm,
                exponent,
                taker_only,
                ..
            } => self.update_fee(
                window,
                FeeSchedule {
                    rate_ppm,
                    exponent,
                    taker_only,
                },
            ),
            Event::BookVerified { token, .. } => {
                if !self.books.contains_key(&token) {
                    return false;
                }
                self.verified.insert(token, self.at_ms);
                true
            }
            Event::Book {
                token,
                ref book,
                fresh,
                ..
            } => {
                if self.for_token(token).is_none() {
                    return false;
                }
                if fresh {
                    self.first_book.entry(token).or_insert(self.at_ms);
                    self.gaps.remove(&token);
                } else {
                    self.verified.remove(&token);
                }
                self.fresh.insert(token, fresh);
                self.books.insert(token, (self.at_ms, book.clone()));
                true
            }
            Event::Print(print) => self.add_print(print),
            Event::VenueTrade {
                asset,
                venue,
                price_micros,
                ..
            } => {
                if price_micros <= 0 {
                    return false;
                }
                self.spot
                    .entry(asset)
                    .or_default()
                    .trades
                    .insert(venue, (self.at_ms, price_micros));
                true
            }
            Event::FeedGap { gap, .. } => {
                for token in self.gap_tokens(gap) {
                    self.books.remove(&token);
                    self.verified.remove(&token);
                    self.first_book.remove(&token);
                    self.fresh.remove(&token);
                    self.mid_history.remove(&token);
                    self.gaps.insert(token, true);
                    self.prints.remove(&token);
                    self.last_buy.remove(&token);
                }
                if let Gap::Asset(asset) = gap {
                    self.spot.entry(asset).or_default().trades.clear();
                }
                true
            }
            _ => true,
        }
    }

    fn update_strike(&mut self, id: WindowId, k_micros: i64, source: StrikeSource) -> bool {
        let Some(w) = self.windows.get_mut(&id) else {
            return false;
        };
        if k_micros <= 0 {
            return false;
        }
        if self
            .strikes
            .get(&id)
            .is_none_or(|&(_, old, _)| old != StrikeSource::Gamma)
        {
            self.strikes.insert(id, (k_micros, source, self.at_ms));
            if source == StrikeSource::Proxy {
                w.k_micros = Some(k_micros);
            }
        }
        true
    }

    fn update_fee(&mut self, id: WindowId, fee: FeeSchedule) -> bool {
        let Some(w) = self.windows.get_mut(&id) else {
            return false;
        };
        if fee.rate_ppm > 1_000_000 {
            return false;
        }
        self.fees.insert(id, (fee, self.at_ms));
        w.fee_rate_ppm = fee.rate_ppm;
        true
    }

    pub(crate) fn gap_tokens(&self, gap: Gap) -> Vec<OutcomeId> {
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
                .get(&(w.id.asset, w.len_s))
                .is_some_and(|t| w.id.t0_s <= *t)
            || !matches!(w.len_s, 300 | 900)
            || w.len_s != w.id.len_s
            || w.tick_pips == 0
            || w.tick_pips >= 10_000
            || w.min_size_micros <= 0
            || w.fee_rate_ppm > 1_000_000
            || w.time_ms(u64::from(w.len_s).saturating_add(30)).is_none()
            || w.k_micros.is_some_and(|k| k <= 0)
        {
            return false;
        }
        if self.windows.len() >= MAX_WINDOWS {
            let Some(id) = self
                .windows
                .values()
                .filter(|old| {
                    old.time_ms(u64::from(old.len_s).saturating_add(30))
                        .is_some_and(|end| self.at_ms >= end)
                })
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

    pub(crate) fn retire(&mut self, id: WindowId) {
        if let Some(w) = self.windows.remove(&id) {
            self.strikes.remove(&id);
            self.fees.remove(&id);
            let t = self.retired.entry((id.asset, id.len_s)).or_default();
            *t = (*t).max(id.t0_s);
            for token in [w.up, w.down] {
                self.books.remove(&token);
                self.verified.remove(&token);
                self.first_book.remove(&token);
                self.fresh.remove(&token);
                self.mid_history.remove(&token);
                self.gaps.remove(&token);
                self.prints.remove(&token);
                self.last_buy.remove(&token);
            }
        }
    }
}
