//! Plan taker debits and advance print-driven maker queues. Matching returns
//! checked plans before balances change. Rejected: midpoint fills and
//! committing one leg of a complete set.
use crate::{
    book::{Book, ShadowDepth},
    event::*,
    fee,
    strategy::GateMode,
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fill {
    pub token: TokenId,
    pub price_pips: u32,
    pub shares_micros: i64,
    pub cost_micros: i64,
    pub fee_micros: i64,
    pub edge_ppm: Option<i64>,
    pub gate_pass: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateFailure {
    pub price_pips: u32,
    pub edge_ppm: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Walk {
    pub fills: Vec<Fill>,
    pub rejected: Option<GateFailure>,
}

impl Walk {
    pub fn shares(&self) -> Option<i64> {
        self.fills
            .iter()
            .try_fold(0_i64, |sum, f| sum.checked_add(f.shares_micros))
    }
    pub fn debit(&self) -> Option<i64> {
        self.fills.iter().try_fold(0_i64, |sum, f| {
            sum.checked_add(f.cost_micros)?.checked_add(f.fee_micros)
        })
    }
}

#[derive(Clone, Copy)]
pub struct TakeRules {
    pub token: TokenId,
    pub cap_pips: u32,
    pub rate_ppm: u32,
    pub model_ppm: Option<u32>,
    pub gate: GateMode,
}

pub fn walk(
    book: &Book,
    shadow: &ShadowDepth,
    rules: TakeRules,
    mut shares: i64,
    mut cash: i64,
) -> Option<Walk> {
    let mut result = Walk::default();
    for &level in book.asks() {
        let price = level.price.pips();
        if price > rules.cap_pips || shares <= 0 || cash <= 0 {
            break;
        }
        let available = shadow.available(level)?.min(shares);
        if available <= 0 {
            continue;
        }
        let edge_ppm = match rules.model_ppm {
            Some(p) => Some(fee::edge(p, rules.rate_ppm, price)?),
            None => None,
        };
        let gate_pass = edge_ppm.is_some_and(|e| e >= fee::GATE_PPM);
        if !gate_pass && rules.gate == GateMode::Enforce {
            result.rejected = Some(GateFailure {
                price_pips: price,
                edge_ppm,
            });
            break;
        }
        let size = max_affordable(available, cash, |n| debit(n, rules.rate_ppm, price))?;
        if size == 0 {
            break;
        }
        let fill = make_fill(
            rules.token,
            price,
            size,
            rules.rate_ppm,
            edge_ppm,
            gate_pass,
        )?;
        cash = cash
            .checked_sub(fill.cost_micros)?
            .checked_sub(fill.fee_micros)?;
        shares = shares.checked_sub(size)?;
        result.fills.push(fill);
        if size < available {
            break;
        }
    }
    Some(result)
}

fn debit(shares: i64, rate: u32, price: u32) -> Option<i64> {
    fee::cost(shares, price)?.checked_add(fee::fee(shares, rate, price)?)
}

pub(crate) fn make_fill(
    token: TokenId,
    price: u32,
    shares: i64,
    rate: u32,
    edge_ppm: Option<i64>,
    gate_pass: bool,
) -> Option<Fill> {
    Some(Fill {
        token,
        price_pips: price,
        shares_micros: shares,
        cost_micros: fee::cost(shares, price)?,
        fee_micros: fee::fee(shares, rate, price)?,
        edge_ppm,
        gate_pass,
    })
}

pub(crate) fn max_affordable(
    mut hi: i64,
    cash: i64,
    cost: impl Fn(i64) -> Option<i64>,
) -> Option<i64> {
    let mut lo = 0_i64;
    while lo < hi {
        let mid = lo.midpoint(hi).checked_add(1)?;
        if cost(mid)? <= cash {
            lo = mid;
        } else {
            hi = mid.checked_sub(1)?;
        }
    }
    Some(lo)
}

pub(crate) fn whole_shares(budget: i64, price: u32, rate: u32) -> Option<i64> {
    whole_shares_at(budget, &[(price, rate)])
}

pub(crate) fn whole_shares_at(budget: i64, legs: &[(u32, u32)]) -> Option<i64> {
    let unit = legs.iter().try_fold(0_u128, |sum, &(price, rate)| {
        let price = u128::from(price);
        let fee = u128::from(rate)
            .checked_mul(price)?
            .checked_mul(10_000_u128.checked_sub(price)?)?;
        sum.checked_add(price.checked_mul(10_000_000_000)?)?
            .checked_add(fee)
    })?;
    let shares = u128::try_from(budget)
        .ok()?
        .checked_mul(100_000_000)?
        .checked_div(unit)?;
    i64::try_from(shares.checked_mul(1_000_000)?).ok()
}

pub fn lock_edge(up: u32, down: u32, rate: u32) -> Option<i64> {
    fee::pair_edge(up, down, rate)
}

pub(crate) fn paired_edge(up: &Walk, down: &Walk, rate: u32) -> Option<i64> {
    let (mut left, mut right) = (up.fills.iter(), down.fills.iter());
    let (mut a, mut b) = (left.next()?, right.next()?);
    let (mut remaining_a, mut remaining_b) = (a.shares_micros, b.shares_micros);
    let mut worst = i64::MAX;
    loop {
        worst = worst.min(lock_edge(a.price_pips, b.price_pips, rate)?);
        let matched = remaining_a.min(remaining_b);
        remaining_a = remaining_a.checked_sub(matched)?;
        remaining_b = remaining_b.checked_sub(matched)?;
        if remaining_a == 0 {
            let Some(next) = left.next() else {
                return Some(worst);
            };
            a = next;
            remaining_a = a.shares_micros;
        }
        if remaining_b == 0 {
            let Some(next) = right.next() else {
                return Some(worst);
            };
            b = next;
            remaining_b = b.shares_micros;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MakerQueue {
    pub token: TokenId,
    pub price_pips: u32,
    pub ahead_micros: i64,
    pub remaining_micros: i64,
    pub visible_ms: u64,
    pub cancel_ms: Option<u64>,
    pub expiry_ms: u64,
}

impl MakerQueue {
    pub fn print(&mut self, print: Print) -> Option<i64> {
        if print.token != self.token
            || print.side != TakerSide::Sell
            || print.size_micros <= 0
            || print.at_ms < self.visible_ms
            || print.at_ms >= self.expiry_ms
            || self.cancel_ms.is_some_and(|cancel| print.at_ms >= cancel)
            || print.price_pips > self.price_pips
        {
            return Some(0);
        }
        let size = if print.price_pips == self.price_pips {
            let ahead = self.ahead_micros.min(print.size_micros);
            self.ahead_micros = self.ahead_micros.checked_sub(ahead)?;
            print.size_micros.checked_sub(ahead)?
        } else {
            print.size_micros
        };
        let filled = size.min(self.remaining_micros);
        self.remaining_micros = self.remaining_micros.checked_sub(filled)?;
        Some(filled)
    }
}

pub fn queue_ahead(own: &Book, complement: Option<&Book>, price: u32) -> Option<i64> {
    if own.best_bid().is_none_or(|bid| price > bid) {
        return Some(0);
    }
    let sum_at = |levels: &[crate::book::Level], p| {
        levels
            .iter()
            .filter(|l| l.price.pips() == p)
            .try_fold(0_i64, |sum, l| sum.checked_add(l.size_micros))
    };
    let own_size = sum_at(own.bids(), price)?;
    match complement {
        Some(book) => Some(own_size.max(sum_at(book.asks(), 10_000_u32.checked_sub(price)?)?)),
        None => Some(own_size),
    }
}
