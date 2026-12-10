//! Causal samples of one outcome's executable best ask, in fixed-point units.
use serde::Serialize;
use std::collections::VecDeque;

const WINDOW_MS: u64 = 3_500;
const MAX_SAMPLES: usize = 4_096;
const MAX_AGE_MS: u64 = 1_500;
const MAX_RANGE_PIPS: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "account-checkpoint", derive(serde::Deserialize))]
pub struct ObservedAsk {
    pub received_ms: u64,
    pub price_pips: u32,
    pub size_micros: i64,
}

#[derive(Clone, Default, Serialize)]
#[cfg_attr(feature = "account-checkpoint", derive(serde::Deserialize))]
pub struct AskHistory {
    samples: VecDeque<(u64, Option<ObservedAsk>)>,
}

impl AskHistory {
    /// A missing or invalid quote supersedes any formerly usable ask.
    pub fn record(&mut self, observed_ms: u64, ask: Option<ObservedAsk>) {
        let ask = ask.filter(|ask| {
            (1..10_000).contains(&ask.price_pips)
                && ask.size_micros >= 0
                && ask.received_ms <= observed_ms
        });
        if let Some(&(previous, previous_ask)) = self.samples.back() {
            if observed_ms < previous {
                self.samples.clear();
            } else if ask == previous_ask {
                return;
            }
        }
        self.samples.push_back((observed_ms, ask));
        while self.samples.len() > MAX_SAMPLES
            || self
                .samples
                .front()
                .is_some_and(|(time, _)| observed_ms - time > WINDOW_MS)
        {
            self.samples.pop_front();
        }
    }

    fn at(&self, cutoff_ms: u64) -> Option<ObservedAsk> {
        let index = self
            .samples
            .partition_point(|(observed, _)| *observed <= cutoff_ms);
        self.samples.get(index.checked_sub(1)?)?.1
    }

    /// The hedge limit and required depth must have held over the previous
    /// 500 ms, including at least one new observation during that interval.
    pub fn funded_for_hedge(&self, decision_ms: u64, limit_pips: u32, minimum_micros: i64) -> bool {
        let Some(begin) = decision_ms.checked_sub(500) else {
            return false;
        };
        if !(1..10_000).contains(&limit_pips) || minimum_micros <= 0 {
            return false;
        }
        let qualifies = |sample: Option<ObservedAsk>, as_of: u64| {
            sample.is_some_and(|ask| {
                ask.price_pips <= limit_pips
                    && ask.size_micros >= minimum_micros
                    && as_of
                        .checked_sub(ask.received_ms)
                        .is_some_and(|age| age <= MAX_AGE_MS)
            })
        };
        let first = self.samples.partition_point(|(at, _)| *at <= begin);
        let last = self.samples.partition_point(|(at, _)| *at <= decision_ms);
        first < last
            && qualifies(self.at(begin), begin)
            && self
                .samples
                .range(first..last)
                .all(|(observed, ask)| qualifies(*ask, *observed))
            && qualifies(self.at(decision_ms), decision_ms)
    }

    /// Evaluate exactly three as-of times, one second apart, at the decision time.
    pub fn stable(&self, decision_ms: u64, minimum_micros: i64) -> bool {
        let Some(earliest) = decision_ms.checked_sub(2000) else {
            return false;
        };
        stable_asks(self.samples_at(earliest), decision_ms, minimum_micros)
    }

    pub(crate) fn samples_at(&self, earliest_ms: u64) -> [Option<ObservedAsk>; 3] {
        [
            earliest_ms,
            earliest_ms.saturating_add(1000),
            earliest_ms.saturating_add(2000),
        ]
        .map(|cutoff| self.at(cutoff))
    }
}

pub(crate) fn stable_asks(
    asks: [Option<ObservedAsk>; 3],
    decision_ms: u64,
    minimum_micros: i64,
) -> bool {
    let ([Some(first), Some(second), Some(third)], Some(earliest)) =
        (asks, decision_ms.checked_sub(2000))
    else {
        return false;
    };
    if minimum_micros <= 0
        || first.received_ms >= second.received_ms
        || second.received_ms >= third.received_ms
        || [first, second, third]
            .into_iter()
            .zip([earliest, earliest + 1000, decision_ms])
            .any(|(ask, cutoff)| {
                !(1..10_000).contains(&ask.price_pips)
                    || ask.size_micros < minimum_micros
                    || cutoff
                        .checked_sub(ask.received_ms)
                        .is_none_or(|age| age > MAX_AGE_MS)
            })
    {
        return false;
    }
    let min = first
        .price_pips
        .min(second.price_pips)
        .min(third.price_pips);
    let max = first
        .price_pips
        .max(second.price_pips)
        .max(third.price_pips);
    max - min <= MAX_RANGE_PIPS
}

#[cfg(test)]
mod tests {
    use super::{AskHistory, ObservedAsk};

    fn ask(received_ms: u64, price_pips: u32, size_micros: i64) -> Option<ObservedAsk> {
        Some(ObservedAsk {
            received_ms,
            price_pips,
            size_micros,
        })
    }

    #[test]
    fn uses_observation_time_not_only_the_source_timestamp() {
        let mut history = AskHistory::default();
        history.record(1000, ask(1000, 4400, 40_000_000));
        history.record(2001, ask(2000, 4500, 40_000_000));
        history.record(3000, ask(3000, 4600, 40_000_000));
        assert!(!history.stable(3000, 40_000_000));
        assert!(history.stable(3001, 40_000_000));
        history.record(3100, None);
        assert!(!history.stable(3100, 40_000_000));
        assert!(history.stable(3001, 40_000_000));
    }

    #[test]
    fn unchanged_source_cannot_make_three_independent_quotes() {
        let mut history = AskHistory::default();
        history.record(1000, ask(1000, 4400, 40_000_000));
        history.record(2000, ask(1000, 4400, 40_000_000));
        history.record(3000, ask(3000, 4400, 40_000_000));
        assert!(!history.stable(3000, 40_000_000));
        history.record(2000, ask(2000, 4400, 40_000_000));
        assert!(!history.stable(3000, 40_000_000));
    }

    #[test]
    fn hedge_requires_causal_depth_through_the_whole_interval() {
        let mut history = AskHistory::default();
        history.record(1000, ask(1000, 4400, 40_000_000));
        history.record(1500, ask(1490, 4400, 40_000_000));
        assert!(!history.funded_for_hedge(1499, 4400, 40_000_000));
        assert!(history.funded_for_hedge(1500, 4400, 40_000_000));
        assert!(!history.funded_for_hedge(1500, 4399, 40_000_000));
        assert!(!history.funded_for_hedge(1500, 4400, 40_000_001));
        history.record(1550, ask(1550, 4400, 39_000_000));
        history.record(1600, ask(1600, 4400, 40_000_000));
        assert!(!history.funded_for_hedge(1600, 4400, 40_000_000));
        history.record(2050, None);
        history.record(2100, ask(2100, 4400, 40_000_000));
        assert!(!history.funded_for_hedge(2100, 4400, 40_000_000));
        history.record(2600, ask(2600, 4400, 40_000_000));
        assert!(history.funded_for_hedge(2600, 4400, 40_000_000));
        assert!(!history.funded_for_hedge(4200, 4400, 40_000_000));
    }
}
