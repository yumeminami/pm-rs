//! Match venue prints to observed decreases on the quoted token. A decrease
//! can confirm bounded volume once. Rejected: advancing queues on cancels.
use crate::event::{OutcomeId, Print, TakerSide};
use alloc::collections::VecDeque;

const EVIDENCE_LIMIT: usize = 8192;

#[derive(Clone, Copy)]
struct Drop {
    at: u64,
    remaining: i64,
    cleared: bool,
}

pub(super) struct Confirmation {
    own_size: Option<i64>,
    drops: VecDeque<Drop>,
    pending: VecDeque<(Print, bool)>,
}

impl Confirmation {
    pub(super) fn new(own_size: Option<i64>) -> Self {
        Self {
            own_size,
            drops: VecDeque::new(),
            pending: VecDeque::new(),
        }
    }

    pub(super) fn book(&mut self, at: u64, size: Option<i64>) {
        let previous = core::mem::replace(&mut self.own_size, size);
        let Some((previous, size)) = previous.zip(size) else {
            return;
        };
        let drop = previous.saturating_sub(size);
        if drop > 0 {
            if self.drops.len() == EVIDENCE_LIMIT {
                self.drops.pop_front();
            }
            self.drops.push_back(Drop {
                at,
                remaining: drop,
                cleared: size == 0,
            });
        }
    }

    pub(super) fn print(&mut self, p: Print, own: OutcomeId, complement: OutcomeId, price: u32) {
        let sell = p.token == own && p.side == TakerSide::Sell && p.price_pips <= price;
        let buy = p.token == complement
            && p.side == TakerSide::Buy
            && p.price_pips == 10_000_u32.saturating_sub(price);
        if (sell || buy) && self.pending.len() < EVIDENCE_LIMIT {
            self.pending.push_back((p, sell && p.price_pips < price));
        }
    }

    pub(super) fn next_ms(&self) -> Option<u64> {
        Some(self.pending.front()?.0.at_ms.saturating_add(251))
    }

    pub(super) fn discard_pending(&mut self) {
        self.pending.clear();
    }

    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn resolve(
        &mut self,
        at: u64,
        end: u64,
        optimistic: bool,
        unconfirmed: &mut u64,
    ) -> Option<(Print, bool)> {
        while let Some(&(p, through)) = self.pending.front() {
            let need = p.size_micros.saturating_add(1) / 2;
            let compatible = |drop: &Drop| {
                drop.at < end && drop.at != p.at_ms && drop.at.abs_diff(p.at_ms) <= 250
            };
            let cleared = self
                .drops
                .iter()
                .filter(|drop| compatible(drop))
                .any(|d| d.cleared);
            let available = self
                .drops
                .iter()
                .filter(|drop| compatible(drop))
                .fold(0_i64, |sum, d| sum.saturating_add(d.remaining));
            let confirmed = if through {
                cleared
            } else {
                available >= need || cleared
            };
            if confirmed || optimistic {
                let mut remaining = need;
                for drop in self.drops.iter_mut().filter(|drop| compatible(drop)) {
                    if remaining <= 0 && !(through || available < need) {
                        break;
                    }
                    if drop.cleared || remaining > 0 {
                        drop.cleared = false;
                        let used = drop.remaining.min(remaining);
                        drop.remaining = drop.remaining.saturating_sub(used);
                        remaining = remaining.saturating_sub(used);
                    }
                }
                self.pending.pop_front();
                return Some((p, through));
            }
            if at < end && at <= p.at_ms.saturating_add(250) {
                break;
            }
            self.pending.pop_front();
            *unconfirmed = unconfirmed.saturating_add(1);
        }
        let earliest = self.pending.front().map_or(at, |(p, _)| p.at_ms);
        self.drops
            .retain(|drop| earliest.saturating_sub(drop.at) <= 250);
        None
    }
}
