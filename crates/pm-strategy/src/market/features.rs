//! Derive Sage features from bounded receipt-time observations. Missing data
//! fails closed. Rejected: inferring a venue, a strike, or a fresh quote.
use super::*;
use crate::fixed::{isqrt, ln_ratio, phi};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Composite {
    pub price_micros: i64,
    pub dispersion_bp_ppm: u64,
    pub venues: [Option<(Venue, u64)>; 3],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Strike {
    pub k_micros: i64,
    pub source: StrikeSource,
    pub khat_micros: Option<i64>,
    pub known_at_ms: Option<u64>,
    pub basis_bp_ppm: Option<u64>,
}

#[derive(Default)]
pub(super) struct Spot {
    pub trades: BTreeMap<Venue, (u64, i64)>,
    series: VecDeque<(u64, i64)>,
    invalid_since: Option<u64>,
    healthy_since: Option<u64>,
    paused: bool,
}

impl Spot {
    fn composite(&self, at: u64) -> Option<Composite> {
        let mut valid: Vec<_> = self
            .trades
            .iter()
            .filter_map(|(&venue, &(time, price))| {
                let age = at.checked_sub(time)?;
                (age <= 2000).then_some((price, venue, age))
            })
            .collect();
        valid.sort_unstable();
        let &(low, _, _) = valid.first()?;
        let &(high, _, _) = valid.last()?;
        let price_micros = match valid.as_slice() {
            [_, _] => low.midpoint(high),
            [_, (mid, _, _), _] => *mid,
            _ => return None,
        };
        let mut venues = [None; 3];
        for (slot, (_, venue, age)) in venues.iter_mut().zip(valid) {
            *slot = Some((venue, age));
        }
        Some(Composite {
            price_micros,
            dispersion_bp_ppm: basis(high, low, price_micros)?,
            venues,
        })
    }

    fn health(&mut self, at: u64) {
        if self.composite(at).is_some() {
            let start = *self.healthy_since.get_or_insert(at);
            self.invalid_since = None;
            if at.saturating_sub(start) >= 60_000 {
                self.paused = false;
            }
        } else {
            let start = *self.invalid_since.get_or_insert(at);
            self.healthy_since = None;
            self.paused |= at.saturating_sub(start) > 5000;
        }
    }
}

fn basis(a: i64, b: i64, denominator: i64) -> Option<u64> {
    u64::try_from(
        u128::from(a.abs_diff(b))
            .checked_mul(10_000_000_000)?
            .checked_div(u128::try_from(denominator).ok()?)?,
    )
    .ok()
}

impl Market {
    pub(super) fn health_before(&mut self, at: u64) {
        for spot in self.spot.values_mut() {
            if spot.healthy_since.is_some() && spot.composite(at).is_none() {
                let mut expiration: Vec<_> = spot
                    .trades
                    .values()
                    .filter(|&&(rx, _)| self.at_ms.saturating_sub(rx) <= 2000)
                    .map(|&(rx, _)| rx.saturating_add(2001))
                    .collect();
                expiration.sort_unstable_by(|a, b| b.cmp(a));
                if let Some(&start) = expiration.get(1) {
                    spot.health(start);
                }
            }
            spot.health(at);
        }
    }

    pub(super) fn update_health(&mut self) {
        for asset in [Asset::Btc, Asset::Eth] {
            self.spot.entry(asset).or_default().health(self.at_ms);
        }
    }

    pub(super) fn sample_before(&mut self, at: u64) {
        if at <= self.at_ms {
            return;
        }
        let next = self
            .sampled_ms
            .map_or(self.at_ms / 1000, |last| (last / 1000).saturating_add(1));
        let end = at.saturating_sub(1) / 1000;
        for second in next.max(end.saturating_sub(3599))..=end {
            let boundary = second.saturating_mul(1000);
            if boundary >= self.at_ms {
                self.sample(boundary);
            }
        }
    }

    pub(super) fn sample(&mut self, at: u64) {
        if self.sampled_ms.is_some_and(|last| last >= at) {
            return;
        }
        self.sampled_ms = Some(at);
        for spot in self.spot.values_mut() {
            if let Some(value) = spot.composite(at) {
                push(&mut spot.series, (at / 1000, value.price_micros), 3600);
            }
        }
        for (&token, (_, book)) in &self.books {
            if self.book_fresh_at(token, at) {
                if let Some(mid) = midpoint(book) {
                    push(
                        self.mid_history.entry(token).or_default(),
                        (at / 1000, mid),
                        70,
                    );
                }
            }
        }
    }

    pub fn composite(&self, asset: Asset) -> Option<Composite> {
        self.spot.get(&asset)?.composite(self.at_ms)
    }

    pub fn spot_paused(&self, asset: Asset) -> bool {
        self.spot.get(&asset).is_some_and(|s| s.paused)
    }

    pub fn spot_at(&self, asset: Asset, second: u64) -> Option<i64> {
        let spot = self.spot.get(&asset)?;
        spot.series
            .binary_search_by_key(&second, |&(at, _)| at)
            .ok()
            .and_then(|index| spot.series.get(index).map(|&(_, price)| price))
    }

    pub fn latest_spot(&self, asset: Asset) -> Option<i64> {
        Some(self.composite(asset)?.price_micros)
    }

    pub fn sigma_ppb(&self, asset: Asset) -> Option<u128> {
        self.sigma_at(asset, self.at_ms / 1000)
    }

    fn sigma_at(&self, asset: Asset, second: u64) -> Option<u128> {
        let mut values = self
            .spot
            .get(&asset)?
            .series
            .iter()
            .rev()
            .skip_while(|&&(at, _)| at > second);
        let &(mut newer, mut price) = values.next()?;
        let earliest = second.saturating_sub(1800);
        let (mut n, mut sum, mut squares) = (0_i128, 0_i128, 0_i128);
        for &(older, previous) in values.take_while(|&&(at, _)| at >= earliest) {
            if newer.checked_sub(older)? == 1 {
                let r = i128::from(ln_ratio(price, previous)?);
                sum = sum.checked_add(r)?;
                squares = squares.checked_add(r.checked_mul(r)?)?;
                n = n.checked_add(1)?;
            }
            (newer, price) = (older, previous);
        }
        if n < 900 {
            return None;
        }
        let variance = n.checked_mul(squares)?.checked_sub(sum.checked_mul(sum)?)?;
        isqrt(u128::try_from(variance).ok()?).checked_div(u128::try_from(n).ok()?)
    }

    pub fn spot_sum(&self, asset: Asset, first: u64, last: u64) -> Option<i128> {
        if last < first {
            return Some(0);
        }
        (first..=last).try_fold(0_i128, |sum, at| {
            sum.checked_add(i128::from(self.spot_at(asset, at)?))
        })
    }

    pub fn strike(&self, w: &Window) -> Option<Strike> {
        self.strike_at(w, self.at_ms)
    }

    fn strike_at(&self, w: &Window, at_ms: u64) -> Option<Strike> {
        let khat = (w.id.t0_s <= at_ms / 1000)
            .then_some(w.id.t0_s)
            .and_then(|t0| t0.checked_sub(59))
            .and_then(|first| self.spot_sum(w.id.asset, first, w.id.t0_s))
            .and_then(|sum| i64::try_from(sum / 60).ok());
        let (k_micros, source, known_at_ms) = self
            .strikes
            .get(&w.id)
            .filter(|(_, _, known)| *known <= at_ms)
            .map(|&(k, source, at)| (k, source, Some(at)))
            .or_else(|| Some((khat.or(w.k_micros)?, StrikeSource::Proxy, None)))?;
        Some(Strike {
            k_micros,
            source,
            khat_micros: khat,
            known_at_ms,
            basis_bp_ppm: khat.and_then(|proxy| basis(k_micros, proxy, proxy)),
        })
    }

    pub fn normal_fv(&self, asset: Asset, spot: i64, strike: i64, remaining: u64) -> Option<u32> {
        self.normal_at(asset, self.at_ms / 1000, spot, strike, remaining)
    }

    fn normal_at(
        &self,
        asset: Asset,
        second: u64,
        spot: i64,
        strike: i64,
        remaining: u64,
    ) -> Option<u32> {
        let log = ln_ratio(spot, strike)?;
        let volatility = self
            .sigma_at(asset, second)?
            .checked_mul(isqrt(u128::from(remaining).checked_mul(1_000_000_000_000)?))?;
        probability(i128::from(log), volatility, 1_000_000_000_000)
    }

    pub fn fv(&self, w: &Window, second: u64, spot: i64, twap: bool) -> Option<u32> {
        let end = w.id.t0_s.checked_add(u64::from(w.len_s))?;
        let model_at = if second == self.at_ms / 1000 {
            self.at_ms
        } else {
            second.checked_mul(1000)?
        };
        let strike = self.strike_at(w, model_at)?.k_micros;
        let m = end.checked_sub(second)?;
        if !twap {
            return self.normal_at(w.id.asset, second, spot, strike, m);
        }
        if m > 60 {
            return None;
        }
        let past = self.spot_sum(w.id.asset, end.checked_sub(59)?, second)?;
        let projected = past.checked_add(i128::from(m).checked_mul(i128::from(spot))?)?;
        let delta = projected.checked_sub(i128::from(strike).checked_mul(60)?)?;
        if m == 0 {
            return Some(if delta >= 0 { 1_000_000 } else { 0 });
        }
        let m = u128::from(m);
        let squares = m
            .checked_mul(m.checked_add(1)?)?
            .checked_mul(m.checked_mul(2)?.checked_add(1)?)?
            / 6;
        let root = isqrt(squares.checked_mul(1_000_000_000_000)?);
        let volatility = self
            .sigma_at(w.id.asset, second)?
            .checked_mul(u128::try_from(spot).ok()?)?
            .checked_mul(root)?;
        probability(delta, volatility, 1_000_000_000_000_000_000_000)
    }

    pub fn book_fresh(&self, token: OutcomeId) -> bool {
        self.book_fresh_at(token, self.at_ms)
    }

    fn book_fresh_at(&self, token: OutcomeId, at: u64) -> bool {
        self.book(token).is_some_and(|(rx, _)| {
            (self.fresh.get(&token) == Some(&true)
                && at.checked_sub(*rx).is_some_and(|age| age <= 3000))
                || self
                    .verified
                    .get(&token)
                    .is_some_and(|v| at.checked_sub(*v).is_some_and(|age| age <= 15_000))
        })
    }

    pub fn mid(&self, token: OutcomeId) -> Option<u32> {
        self.book_fresh(token).then_some(())?;
        midpoint(&self.book(token)?.1)
    }

    pub fn mid_at(&self, token: OutcomeId, second: u64) -> Option<u32> {
        self.mid_history
            .get(&token)?
            .iter()
            .rev()
            .find(|&&(at, _)| at == second)
            .map(|&(_, mid)| mid)
    }

    pub fn book_since(&self, token: OutcomeId) -> Option<u64> {
        self.first_book.get(&token).copied()
    }

    pub fn feed_gap(&self, w: &Window) -> bool {
        [w.up, w.down].into_iter().any(|t| !self.book_fresh(t))
    }

    pub fn ws_gap(&self, token: OutcomeId) -> bool {
        self.gaps.contains_key(&token)
    }

    pub fn fee_schedule(&self, window: WindowId) -> Option<FeeSchedule> {
        let &(schedule, at) = self.fees.get(&window)?;
        (self.at_ms.saturating_sub(at) <= 300_000).then_some(schedule)
    }

    pub fn verified_age_ms(&self, token: OutcomeId) -> Option<u64> {
        self.at_ms.checked_sub(*self.verified.get(&token)?)
    }

    pub fn ofi_30(&self, w: &Window) -> Option<i64> {
        let mut sum = 0_i128;
        for token in [w.up, w.down] {
            for p in self
                .prints(token)
                .filter(|p| self.at_ms.saturating_sub(p.at_ms) <= 30_000)
            {
                let usd = i128::from(p.price_pips).checked_mul(i128::from(p.size_micros))?;
                sum = if (p.side == TakerSide::Buy) == (token == w.up) {
                    sum.checked_add(usd)?
                } else {
                    sum.checked_sub(usd)?
                };
            }
        }
        i64::try_from(sum / 10_000).ok()
    }
}

fn midpoint(book: &Book) -> Option<u32> {
    let (bid, ask) = (book.best_bid()?, book.best_ask()?);
    (ask.checked_sub(bid)? <= 1000).then_some(bid.checked_add(ask)?.checked_mul(50)?)
}

fn push<T>(series: &mut VecDeque<T>, point: T, capacity: usize) {
    if series.len() == capacity {
        series.pop_front();
    }
    series.push_back(point);
}

fn probability(delta: i128, volatility: u128, scale: i128) -> Option<u32> {
    if volatility == 0 {
        return Some(if delta >= 0 { 1_000_000 } else { 0 });
    }
    let z = delta
        .checked_mul(scale)?
        .checked_div(i128::try_from(volatility).ok()?)?;
    Some(phi(i64::try_from(z.clamp(-4_000_000, 4_000_000)).ok()?))
}
