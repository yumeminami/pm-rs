//! Reuse only byte encodings whose complete current OrderView still compares equal.
//! Recovery owns this bounded cache; account money and summary always recompute.
use super::{Account, OrderView, Result};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct OrderCache {
    rows: BTreeMap<u64, (OrderView, Box<RawValue>)>,
    bytes: usize,
}
impl OrderCache {
    fn fallback(&mut self, account: &Account) -> Result<String> {
        self.rows.clear();
        self.bytes = 0;
        account.summary(false)
    }

    pub(crate) fn summary(&mut self, account: &Account) -> Result<String> {
        let resident = account.execution.orders();
        if resident.len() > 512 {
            return self.fallback(account);
        }
        self.rows.retain(|id, _| resident.contains_key(id));
        let Some(bytes) = self
            .rows
            .values()
            .try_fold(0usize, |n, (_, encoded)| n.checked_add(encoded.get().len()))
        else {
            return self.fallback(account);
        };
        self.bytes = bytes;
        for (id, order) in resident {
            let view = OrderView::new(order)?;
            if self.rows.get(id).is_some_and(|(key, _)| *key == view) {
                continue;
            }
            let encoded = serde_json::value::to_raw_value(&view)?;
            let previous = self.rows.get(id).map_or(0, |(_, raw)| raw.get().len());
            let next = self
                .bytes
                .checked_sub(previous)
                .and_then(|n| n.checked_add(encoded.get().len()));
            let Some(next) =
                next.filter(|n| *n <= 4 * 1024 * 1024 && encoded.get().len() <= 8 * 1024)
            else {
                drop(encoded);
                drop(view);
                return self.fallback(account);
            };
            self.rows.insert(*id, (view, encoded));
            self.bytes = next;
        }
        let orders: Vec<_> = self.rows.values().map(|(_, raw)| raw.as_ref()).collect();
        let summary = account.summary_orders(false, orders)?;
        #[cfg(test)]
        crate::require(
            summary == account.summary(false)?,
            "cached order summary differs",
        )?;
        Ok(summary)
    }

    #[cfg(test)]
    pub(crate) fn size(&self) -> (usize, usize) {
        (self.rows.len(), self.bytes)
    }
}
