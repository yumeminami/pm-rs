//! Policy planning on the authenticated account's actual money and reservations.
//! No writer or send capability is copied. See docs/STRATEGY_DISPATCH.md.
//! Replay keeps the original ingestion rules for version 1 records so their
//! account digests remain verifiable after maker grace was introduced.
mod costs;
pub mod cycle;
mod digest_cache;
mod parameters;
mod runtime;
mod signals;
mod snapshot;
pub mod streams;
use crate::{
    model::Account,
    require,
    strategy_runtime::{self, Decisions, Runtime},
    Result,
};
pub use costs::Release as CostRelease;
pub(crate) use digest_cache::DigestCache;
use serde::{Deserialize, Serialize};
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
    pub fn plan_automation(&self, event: Event) -> Result<(Self, Record)> {
        let before = self.automation_digest()?;
        let (next, record) = self.plan_automation_before(event, before, 2, None)?;
        let legacy = Record {
            automation_version: 1,
            ..record.clone()
        };
        // Version 1 must reproduce the decisions as well as the account digest.
        if self
            .plan_automation_before(legacy.event.clone(), before, 1, None)
            .is_ok_and(|(_, expected)| expected == legacy)
        {
            return Ok((next, legacy));
        }
        Ok((next, record))
    }
    fn plan_automation_before(
        &self,
        event: Event,
        before: [u8; 32],
        version: u8,
        cache: Option<&mut DigestCache>,
    ) -> Result<(Self, Record)> {
        let mut next = self.automation_snapshot()?;
        next.ingest_automation(&event, version == 1)?;
        let decisions = strategy_runtime::decide(&mut next)?;
        next.validate_automation_decisions(&decisions)?;
        next.automation_mut()?.decisions = decisions.clone();
        let record = Record {
            automation_version: version,
            event,
            decisions,
            before,
            after: digest_cache::digest(&next, cache)?,
        };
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
            matches!(record.automation_version, 1 | 2) && record.before == before,
            "automation record predecessor",
        )?;
        if resimulate {
            let (next, expected) = self.plan_automation_before(
                record.event.clone(),
                before,
                record.automation_version,
                cache,
            )?;
            require(
                expected == *record,
                "automation policy resimulation differs",
            )?;
            // The planner already applied these exact operations on a data-only
            // preview and checked both digests. Publish it only after equality.
            *self = next;
            return Ok(());
        }
        *self = self.recover_automation(record, record.automation_version == 1, cache)?;
        Ok(())
    }
    fn recover_automation(
        &self,
        record: &Record,
        legacy_depth_cancel: bool,
        cache: Option<&mut DigestCache>,
    ) -> Result<Self> {
        let mut next = self.automation_snapshot()?;
        next.ingest_automation(&record.event, legacy_depth_cancel)?;
        next.validate_automation_decisions(&record.decisions)?;
        for step in &record.decisions.steps {
            for op in &step.operations {
                next.apply(step.market, step.leg, op)?;
            }
        }
        let state = next.automation_mut()?;
        state
            .quote_values
            .record(state.now, &record.decisions.valuations);
        state.decisions = record.decisions.clone();
        require(
            digest_cache::digest(&next, cache)? == record.after,
            "automation record result",
        )?;
        Ok(next)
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
