//! Paired publication rules over the shared parameter document.
use super::{config::Params, owner::hash, state::State};
pub use crate::strategy_runtime::parameters::{fingerprint, Applied, Document};
use crate::{require, Result};

impl State {
    pub fn effective_parameters(&self) -> Applied {
        self.parameters
            .clone()
            .unwrap_or_else(|| Applied::opening(&self.config))
    }
    pub fn parameter_view(&self) -> Result<serde_json::Value> {
        self.effective_parameters().view()
    }
    pub fn parameter_ref(&self) -> &str {
        self.parameters
            .as_ref()
            .map_or(&self.config.parameter_ref, |p| &p.document.reference)
    }
    pub fn parameter_hash(&self) -> Result<Option<[u8; 32]>> {
        self.parameters.as_ref().map(Applied::hash).transpose()
    }
    pub fn params_for_market(&self, market: u64) -> Result<Params> {
        let symbol = self.market(market)?.symbol;
        match &self.parameters {
            Some(p) => p.document.params(symbol),
            None => Ok(self.config.params.clone()),
        }
    }
    pub fn budget_for_market(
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
    pub fn configure(&mut self, expected: [u8; 32], document: &Document) -> Result<()> {
        document.check()?;
        require(self.paused, "paired parameters require pause")?;
        require(
            self.execution.orders().values().all(|o| !o.active()),
            "paired parameters require drained orders",
        )?;
        let current = self.effective_parameters();
        require(hash(&current)? == expected, "paired stale parameters")?;
        require(current.document != *document, "paired parameters unchanged")?;
        self.parameters = Some(Applied {
            revision: super::add(current.revision, 1)?,
            previous: Some(expected),
            sequence: self.sequence,
            at_ms: self.now,
            document: document.clone(),
        });
        Ok(())
    }
}
