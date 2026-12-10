//! Release current strategy exposure, never erase historical turnover or fees.
use crate::{model::Account, require, strategy_runtime::config::Leg, Error, Result};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub instrument: [u8; 32],
    pub transaction: [u8; 32],
    pub cost_micros: i64,
}
fn plus(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("automation money overflow"))
}
impl Account {
    pub(super) fn automation_acquisition_cost(&self, instruments: &[InstrumentId]) -> Result<i64> {
        let retired = self
            .history
            .as_ref()
            .map_or(Ok(0), |h| h.executions.cost(instruments))?;
        self.execution
            .book()
            .trades()
            .filter(|(_, row)| {
                instruments.contains(&row.instrument())
                    && row.trade().state() != Some(pm_ledger::Settlement::Reversed)
            })
            .try_fold(retired, |sum, (_, row)| {
                let e = row.trade().execution();
                require(
                    e.side() == pm_types::Side::Buy,
                    "automation unexpected sell",
                )?;
                plus(sum, plus(e.gross_cash()?.micros(), e.cash_fee().micros())?)
            })
    }
    pub(crate) fn automation_open_cost(&self, instruments: &[InstrumentId]) -> Result<i64> {
        let cost = self.automation_acquisition_cost(instruments)?;
        self.remaining_automation_cost(instruments, cost)
    }
    pub(super) fn remaining_automation_cost(
        &self,
        instruments: &[InstrumentId],
        cost: i64,
    ) -> Result<i64> {
        let released = self
            .automation_state()?
            .cost_releases
            .iter()
            .filter(|r| instruments.iter().any(|id| id.bytes() == r.instrument))
            .try_fold(0, |sum, r| plus(sum, r.cost_micros))?;
        cost.checked_sub(released)
            .filter(|cost| *cost >= 0)
            .ok_or(Error::Invalid(
                "automation cost release exceeds acquisition",
            ))
    }
    fn converted_cost(&self, instrument: InstrumentId) -> Result<Release> {
        require(
            self.execution.book().converted(instrument),
            "automation cost requires verified conversion",
        )?;
        let redemption = self
            .redemptions
            .iter()
            .find(|r| {
                r.positions
                    .iter()
                    .any(|p| p.instrument == instrument.bytes())
            })
            .ok_or(Error::Invalid("automation cost lacks conversion identity"))?;
        require(
            self.execution
                .book()
                .ledger(instrument)?
                .inventory()?
                .micros()
                == 0,
            "automation converted inventory is not empty",
        )?;
        Ok(Release {
            instrument: instrument.bytes(),
            transaction: redemption.transaction,
            cost_micros: self.automation_acquisition_cost(&[instrument])?,
        })
    }
    /// Deterministic first eligible leg; the serial owner records at most one
    /// per dispatch. Recovery only consumes recorded inputs, never this scheduler.
    pub fn next_automation_cost_release(&self) -> Result<Option<Release>> {
        let Some(state) = &self.automation else {
            return Ok(None);
        };
        for market in &state.config.markets {
            for leg in [Leg::Up, Leg::Down] {
                let id = market.token(leg)?;
                if self.execution.book().converted(id)
                    && !state
                        .cost_releases
                        .iter()
                        .any(|r| r.instrument == id.bytes())
                {
                    return self.converted_cost(id).map(Some);
                }
            }
        }
        Ok(None)
    }
    pub(super) fn release_automation_cost(&mut self, release: &Release) -> Result<()> {
        require(
            self.automation_state()?.cost_releases.len() < crate::instruments::LIMIT,
            "automation cost release capacity",
        )?;
        require(
            self.next_automation_cost_release()?.as_ref() == Some(release),
            "automation cost release differs from verified conversion",
        )?;
        // The portfolio's converted marker already fences new fills/placements.
        // Preserve all monetary/qualification state; only policy room changes.
        self.automation_mut()?.cost_releases.push(release.clone());
        Ok(())
    }
}
