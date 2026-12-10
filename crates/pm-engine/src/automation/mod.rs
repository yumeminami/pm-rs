//! Policy planning on the authenticated account's actual money and reservations.
//! No writer or send capability is copied. See docs/STRATEGY_DISPATCH.md.
mod costs;
pub mod cycle;
mod digest_cache;
mod dual_mm;
mod parameters;
mod runtime;
mod signals;
mod snapshot;
pub mod streams;
mod wvm;
mod wvm_risk;
use crate::{
    model::Account,
    require,
    strategy_runtime::{self, config::Leg, Decisions, Op, Runtime, Step},
    Result,
};
pub use costs::Release as CostRelease;
pub(crate) use digest_cache::DigestCache;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Default)]
pub(crate) struct PlanningTiming {
    pub before_digest: Duration,
    pub snapshot: Duration,
    pub ingest: Duration,
    pub policy: Duration,
    pub validation: Duration,
    pub after_digest: Duration,
}

pub use signals::{Event, Input, State};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub automation_version: u8,
    pub event: Event,
    pub decisions: Decisions,
    pub before: [u8; 32],
    pub after: [u8; 32],
}
/// One verified result, usable only for the immediately next automation record
/// on the same account. The recovery loop drops it for every other frame kind.
pub(crate) struct VerifiedPredecessor {
    after: [u8; 32],
}
impl Account {
    fn btc5_step(
        &mut self,
        steps: &mut Vec<Step>,
        market: u64,
        leg: Leg,
        taker: bool,
        reason: &str,
        op: Op,
    ) -> Result<()> {
        self.apply(market, leg, &op)?;
        steps.push(Step {
            market,
            leg,
            taker,
            reason: reason.into(),
            operations: vec![op],
        });
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn preview_wvm_quotes(&mut self, event: &Event) -> Result<Decisions> {
        self.ingest_automation(event)?;
        self.decide_wvm_btc5()
    }
    pub fn plan_automation(&self, event: Event) -> Result<(Self, Record)> {
        self.plan_automation_before(event, self.automation_digest()?, None, |_| {})
    }
    #[cfg(unix)]
    pub(crate) fn plan_automation_cached(
        &self,
        event: Event,
        cache: &mut DigestCache,
    ) -> Result<(Self, Record, PlanningTiming)> {
        let start = std::time::Instant::now();
        let before = cache.digest(self)?;
        let mut last = std::time::Instant::now();
        let mut timing = PlanningTiming {
            before_digest: last - start,
            ..PlanningTiming::default()
        };
        let (next, record) = self.plan_automation_before(event, before, Some(cache), |field| {
            let end = std::time::Instant::now();
            *field(&mut timing) = end - last;
            last = end;
        })?;
        Ok((next, record, timing))
    }
    fn plan_automation_before(
        &self,
        event: Event,
        before: [u8; 32],
        cache: Option<&mut DigestCache>,
        mut mark: impl FnMut(fn(&mut PlanningTiming) -> &mut Duration),
    ) -> Result<(Self, Record)> {
        let mut next = self.automation_snapshot()?;
        mark(|t| &mut t.snapshot);
        next.ingest_automation(&event)?;
        mark(|t| &mut t.ingest);
        let decisions = if next.automation_state()?.config.wvm_btc5() {
            next.decide_wvm_btc5()?
        } else if next.btc5_trial().is_some() {
            next.decide_dual_mm_btc5()?
        } else {
            strategy_runtime::decide(&mut next)?
        };
        mark(|t| &mut t.policy);
        next.validate_automation_decisions(&decisions)?;
        next.automation_mut()?.decisions = decisions.clone();
        mark(|t| &mut t.validation);
        let record = Record {
            automation_version: 1,
            event,
            decisions,
            before,
            after: digest_cache::digest(&next, cache)?,
        };
        mark(|t| &mut t.after_digest);
        Ok((next, record))
    }
    /// Uncached test oracle; recovery reuses only value-checked tuple encodings.
    #[cfg(test)]
    pub fn apply_automation(&mut self, record: &Record, resimulate: bool) -> Result<()> {
        let before = self.automation_digest()?;
        self.apply_automation_before(record, resimulate, before, None)
    }
    pub fn replay_automation(
        &mut self,
        record: &Record,
        resimulate: bool,
        predecessor: Option<VerifiedPredecessor>,
        cache: &mut DigestCache,
    ) -> Result<VerifiedPredecessor> {
        let before = match predecessor {
            Some(verified) => verified.after,
            None => cache.digest(self)?,
        };
        self.apply_automation_before(record, resimulate, before, Some(cache))?;
        Ok(VerifiedPredecessor {
            after: record.after,
        })
    }
    fn apply_automation_before(
        &mut self,
        record: &Record,
        resimulate: bool,
        before: [u8; 32],
        cache: Option<&mut DigestCache>,
    ) -> Result<()> {
        require(
            record.automation_version == 1 && record.before == before,
            "automation record predecessor",
        )?;
        if resimulate {
            let (next, expected) =
                self.plan_automation_before(record.event.clone(), before, cache, |_| {})?;
            require(
                expected == *record,
                "automation policy resimulation differs",
            )?;
            // The planner already applied these exact operations on a data-only
            // preview and checked both digests. Publish it only after equality.
            *self = next;
            return Ok(());
        }
        let mut next = self.automation_snapshot()?;
        next.ingest_automation(&record.event)?;
        next.validate_automation_decisions(&record.decisions)?;
        for step in &record.decisions.steps {
            for op in &step.operations {
                next.apply(step.market, step.leg, op)?;
            }
        }
        next.automation_mut()?.decisions = record.decisions.clone();
        require(
            digest_cache::digest(&next, cache)? == record.after,
            "automation record result",
        )?;
        *self = next;
        Ok(())
    }
    fn validate_automation_decisions(&self, decisions: &Decisions) -> Result<()> {
        let state = self.automation_state()?;
        require(
            decisions.valuations.len() == state.config.markets.len()
                && decisions.steps.len() <= 512,
            "automation decision bounds",
        )?;
        for (market, v) in state.config.markets.iter().zip(&decisions.valuations) {
            require(
                market.id == v.market
                    && v.reason.len() <= 64
                    && v.fair_value_ppt
                        .is_none_or(|p| (0..=1_000_000_000_000).contains(&p)),
                "automation valuation identity",
            )?;
        }
        for step in &decisions.steps {
            require(
                step.reason.len() <= 128 && step.operations.len() <= 4,
                "automation step bounds",
            )?;
        }
        Ok(())
    }
}
