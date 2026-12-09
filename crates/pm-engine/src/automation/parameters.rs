//! Effective settings change only at a drained, paused owner boundary.
use super::State;
use crate::{model::Account, require, strategy_runtime::parameters::Applied, Error, Result};

impl State {
    pub fn effective_parameters(&self) -> Applied {
        self.parameters
            .clone()
            .unwrap_or_else(|| Applied::opening(&self.config))
    }
    pub fn parameter_ref(&self) -> &str {
        self.parameters
            .as_ref()
            .map_or(&self.config.parameter_ref, |p| &p.document.reference)
    }
    pub(super) fn params_for_market(
        &self,
        market: u64,
    ) -> Result<crate::strategy_runtime::config::Params> {
        let symbol = self.market(market)?.symbol;
        self.parameters.as_ref().map_or_else(
            || Ok(self.config.params.clone()),
            |p| p.document.params(symbol),
        )
    }
    pub(super) fn budget_for_market(
        &self,
        market: u64,
    ) -> Result<Option<crate::strategy_runtime::budget::Limits>> {
        let symbol = self.market(market)?.symbol;
        Ok(self
            .parameters
            .as_ref()
            .and_then(|p| p.document.v3_budget_taker.as_ref())
            .and_then(|p| p.limits(symbol)))
    }
}
impl Account {
    pub(super) fn configure_automation(
        &mut self,
        expected: [u8; 32],
        document: &crate::strategy_runtime::parameters::Document,
        session: u64,
        request_id: &str,
    ) -> Result<()> {
        document.check()?;
        require(
            document.v3_budget_taker.is_none() || self.identity.protocol_version == 3,
            "budget profile requires authenticated V3 owner",
        )?;
        let state = self.automation_state()?;
        require(!state.config.wvm_btc5(), "WVM pilot parameters are frozen")?;
        require(
            pm_ctl::valid_id(request_id)
                && state.paused
                && self
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.session == session && r.paused && !r.cancel_all),
            "automation parameters require current paused runtime",
        )?;
        require(
            !self.financial_pending(),
            "automation parameters financial work pending",
        )?;
        for order in self.execution.orders().values() {
            require(
                order.terminal() && !order.pending(),
                "automation parameters require drained orders",
            )?;
            require(
                match order.hold()? {
                    pm_risk::Hold::Cash(n) => n.micros() == 0,
                    pm_risk::Hold::Shares(n) => n.is_none(),
                },
                "automation parameters require zero reservations",
            )?;
        }
        let current = state.effective_parameters();
        require(current.hash()? == expected, "automation stale parameters")?;
        require(
            current.document != *document,
            "automation parameters unchanged",
        )?;
        let applied = Applied {
            revision: current
                .revision
                .checked_add(1)
                .ok_or(Error::Invalid("parameter revision exhausted"))?,
            previous: Some(expected),
            sequence: state.sequence,
            at_ms: state.now,
            document: document.clone(),
        };
        self.automation_mut()?.parameters = Some(applied);
        Ok(())
    }
}
