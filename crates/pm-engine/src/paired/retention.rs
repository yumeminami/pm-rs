//! Bounded resident orders; immutable execution identities stay in the ledger.
use super::{
    add, sim,
    state::{State, ORDER_LIMIT},
};
use crate::{require, Error, Result};
use serde::{Deserialize, Serialize};

const COMPACT_AT: usize = ORDER_LIMIT / 2;
const RECENT_TERMINAL: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retirement {
    pub through: u64,
    pub orders: Vec<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Retention {
    pub through: u64,
    pub archived_orders: u64,
}

impl State {
    pub(super) fn retirement(&self) -> Option<Retirement> {
        if self.execution.orders().len() < COMPACT_AT {
            return None;
        }
        // Recent diagnostics must not prevent a quote when the resident map is
        // full. At that boundary, reclaim every eligible terminal object.
        let keep = if self.execution.orders().len() >= ORDER_LIMIT {
            0
        } else {
            RECENT_TERMINAL
        };
        let cut = self
            .execution
            .orders()
            .values()
            .rev()
            .filter(|o| !o.active())
            .nth(keep)?
            .spec
            .id;
        let waiting = self
            .execution
            .orders()
            .values()
            .find(|o| o.core().waiting())
            .map_or(self.next_id, |o| o.spec.id);
        let through = cut
            .max(self.retention.as_ref().map_or(0, |r| r.through))
            .min(waiting.saturating_sub(1));
        let orders = self.terminal_through(through);
        if orders.is_empty() {
            None
        } else {
            Some(Retirement { through, orders })
        }
    }

    pub(super) fn retirement_through(&self, cut: u64) -> Option<Retirement> {
        let waiting = self
            .execution
            .orders()
            .values()
            .filter(|o| o.core().waiting())
            .map(|o| o.spec.id)
            .min()
            .unwrap_or(self.next_id);
        let through = cut
            .max(self.retention.as_ref().map_or(0, |r| r.through))
            .min(waiting.saturating_sub(1));
        let orders = self.terminal_through(through);
        if orders.is_empty() {
            None
        } else {
            Some(Retirement { through, orders })
        }
    }

    fn terminal_through(&self, through: u64) -> Vec<u64> {
        self.execution
            .orders()
            .range(..=through)
            .filter(|(_, o)| !o.active())
            .map(|(id, _)| *id)
            .collect()
    }

    pub(super) fn retire(&mut self, r: &Retirement) -> Result<()> {
        require(
            r.through > 0
                && r.through < self.next_id
                && r.through >= self.retention.as_ref().map_or(0, |s| s.through)
                && !r.orders.is_empty()
                && r.orders.len() <= ORDER_LIMIT
                && self.terminal_through(r.through) == r.orders
                && self
                    .execution
                    .orders()
                    .range(..=r.through)
                    .all(|(_, o)| !o.core().waiting()),
            "paired retirement identity/boundary",
        )?;
        let archived_orders = add(
            self.retention.as_ref().map_or(0, |s| s.archived_orders),
            u64::try_from(r.orders.len()).map_err(|_| Error::Invalid("paired retirement count"))?,
        )?;
        // Validate ownership before pruning either copy. Only an inactive owner
        // may be absent later when a retained execution receives finality.
        for venue in self.venues.values() {
            for order in venue.matcher.orders() {
                let owner = self
                    .execution
                    .orders()
                    .get(&order.intent.id().get())
                    .ok_or(Error::Invalid("paired matcher order ownership"))?;
                require(
                    !order.active() || owner.active(),
                    "paired retirement live matcher",
                )?;
            }
        }
        for venue in self.venues.values_mut() {
            sim(venue.matcher.retire_terminal_through(r.through))?;
        }
        self.execution.retire(r.through, &r.orders)?;
        self.retention = Some(Retention {
            through: r.through,
            archived_orders,
        });
        Ok(())
    }

    pub(super) fn retired(&self, id: u64) -> bool {
        id > 0
            && id < self.next_id
            && !self.execution.orders().contains_key(&id)
            && self.retention.as_ref().is_some_and(|r| id <= r.through)
    }
}
