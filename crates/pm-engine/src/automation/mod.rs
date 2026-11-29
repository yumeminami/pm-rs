//! Policy planning on the authenticated account's actual money and reservations.
//! No writer or send capability is copied. See docs/STRATEGY_DISPATCH.md.
pub mod cycle;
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
impl Account {
    pub fn plan_automation(&self, event: Event) -> Result<(Self, Record)> {
        let mut next = self.automation_snapshot()?;
        next.ingest_automation(&event)?;
        let decisions = strategy_runtime::decide(&mut next)?;
        next.automation_mut()?.decisions = decisions.clone();
        let record = Record {
            automation_version: 1,
            event,
            decisions,
            before: self.automation_digest()?,
            after: next.automation_digest()?,
        };
        Ok((next, record))
    }
    /// Recovery applies concrete operations; resimulation is opt-in and pure.
    pub fn apply_automation(&mut self, record: &Record, resimulate: bool) -> Result<()> {
        require(
            record.automation_version == 1 && record.before == self.automation_digest()?,
            "automation record predecessor",
        )?;
        if resimulate {
            let (_, expected) = self.plan_automation(record.event.clone())?;
            require(
                expected == *record,
                "automation policy resimulation differs",
            )?;
        }
        let mut next = self.automation_snapshot()?;
        next.ingest_automation(&record.event)?;
        let state = next.automation_state()?;
        require(
            record.decisions.valuations.len() == state.config.markets.len()
                && record.decisions.steps.len() <= 512,
            "automation decision bounds",
        )?;
        for (market, v) in state
            .config
            .markets
            .iter()
            .zip(&record.decisions.valuations)
        {
            require(
                market.id == v.market
                    && v.reason.len() <= 64
                    && v.fair_value_ppt
                        .is_none_or(|p| (0..=1_000_000_000_000).contains(&p)),
                "automation valuation identity",
            )?;
        }
        for step in &record.decisions.steps {
            require(
                step.reason.len() <= 128 && step.operations.len() <= 4,
                "automation step bounds",
            )?;
            for op in &step.operations {
                next.apply(step.market, step.leg, op)?;
            }
        }
        next.automation_mut()?.decisions = record.decisions.clone();
        require(
            next.automation_digest()? == record.after,
            "automation record result",
        )?;
        *self = next;
        Ok(())
    }
}
