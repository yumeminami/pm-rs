//! Bounded owner state: cold reservations stay in the execution account.
//! Durable cursor state is not process-local scan freshness or send authority.
use crate::{model::Order, require, Error, Result};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Scope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<u64>,
    pub generation: u64,
    pub scan_generation: u64,
    pub completed: Option<u64>,
    pub cursor: Option<String>,
    pub error: Option<String>,
}
#[derive(Clone, Default)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub(crate) struct State {
    pub markets: super::markets::Totals,
    pub executions: super::execution_totals::Totals,
    pub retired: u64,
    pub revision: u64,
    pub digest: [u8; 32],
    pub scopes: BTreeMap<InstrumentId, Scope>,
    pub receipts: BTreeSet<(u64, [u8; 32])>,
    pub reconcile: BTreeSet<u64>,
}
impl State {
    pub fn view(&self, resident_executions: usize) -> serde_json::Value {
        let scopes: Vec<_> = self
            .scopes
            .iter()
            .map(|(id, scope)| (id.bytes(), scope))
            .collect();
        let mut view = serde_json::Map::from_iter([
            ("version".into(), serde_json::json!(1)),
            ("retired_orders".into(), serde_json::json!(self.retired)),
            ("revision".into(), serde_json::json!(self.revision)),
            ("digest".into(), serde_json::json!(self.digest)),
            ("scopes".into(), serde_json::json!(scopes)),
            ("pending_receipts".into(), serde_json::json!(self.receipts)),
            ("reconcile".into(), serde_json::json!(self.reconcile)),
        ]);
        if self.executions.count != 0 {
            view.insert(
                "executions".into(),
                self.executions.view(resident_executions),
            );
        }
        if self.markets.enabled {
            view.insert("markets".into(), serde_json::json!(&self.markets));
        }
        serde_json::Value::Object(view)
    }
    pub fn pending(&self) -> bool {
        self.scopes
            .values()
            .any(|s| s.cursor.is_some() || s.error.is_some() || s.completed != Some(s.generation))
    }
    pub fn next_generation(&self, id: InstrumentId) -> Result<u64> {
        self.scopes
            .get(&id)
            .map_or(0, |s| s.generation)
            .checked_add(1)
            .ok_or(Error::Invalid("history scope generation exhausted"))
    }
    pub fn signed(&mut self, id: InstrumentId, generation: u64) {
        self.scopes.entry(id).or_default().generation = generation;
    }
    pub fn check_receipts(
        &self,
        id: u64,
        discovery: &crate::discovery::DiscoveryState,
    ) -> Result<()> {
        let other = self
            .receipts
            .iter()
            .filter(|(owner, _)| *owner != id)
            .count();
        require(
            other
                .checked_add(discovery.transactions().len())
                .is_some_and(|n| n <= 4096),
            "historical pending work capacity",
        )
    }
    pub(super) fn revise(&mut self, order: &Order, hash: [u8; 32], retired: bool) -> Result<()> {
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("history revision exhausted"))?;
        if retired {
            next.retired = next
                .retired
                .checked_add(1)
                .ok_or(Error::Invalid("history order count"))?;
        }
        let id = order.input.id;
        next.digest = pm_codec::sha256(&serde_json::to_vec(&(
            "authenticated-history-v1",
            self.digest,
            next.revision,
            id,
            hash,
        ))?);
        next.receipts.retain(|(owner, _)| *owner != id);
        next.receipts.extend(
            order
                .discovery
                .transactions()
                .into_iter()
                .map(|tx| (id, tx)),
        );
        next.reconcile.remove(&id);
        if order.core().risk().needs_reconcile() {
            next.reconcile.insert(id);
        }
        require(
            next.receipts.len() <= 4096 && next.reconcile.len() <= 4096,
            "historical pending work capacity",
        )?;
        *self = next;
        Ok(())
    }
}
