//! Value-checked tuple encodings used for recovery and WVM live planning; no cached authority.
//! Bounds fall back to the original digest. See RECOVERY_ENCODING_CACHE.md.
use crate::{model, Result};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

const MAX_ORDERS: usize = 512;
const MAX_VALUE: usize = 8 * 1024;
const MAX_BYTES: usize = 4 * 1024 * 1024;

struct Tuple {
    input: model::Input,
    unsigned: bool,
    ceiling: Option<i64>,
    encoded: Box<RawValue>,
}
impl Tuple {
    fn matches(&self, input: &model::Input, unsigned: bool, ceiling: Option<i64>) -> bool {
        &self.input == input && self.unsigned == unsigned && self.ceiling == ceiling
    }
}

#[derive(Default)]
pub(crate) struct DigestCache {
    orders: BTreeMap<u64, Tuple>,
    bytes: usize,
    summary: model::SummaryOrderCache,
}
impl DigestCache {
    fn fallback(&mut self, account: &model::Account) -> Result<[u8; 32]> {
        self.orders.clear();
        self.bytes = 0;
        self.summary = model::SummaryOrderCache::default();
        account.automation_digest()
    }

    pub(crate) fn digest(&mut self, account: &model::Account) -> Result<[u8; 32]> {
        let resident = account.execution.orders();
        if resident.len() > MAX_ORDERS {
            return self.fallback(account);
        }
        self.orders.retain(|id, _| resident.contains_key(id));
        let Some(bytes) = self
            .orders
            .values()
            .try_fold(0usize, |n, row| n.checked_add(row.encoded.get().len()))
        else {
            return self.fallback(account);
        };
        self.bytes = bytes;
        for (id, order) in resident {
            let ceiling = order.core().risk().ceiling().map(|n| n.micros());
            if self
                .orders
                .get(id)
                .is_some_and(|row| row.matches(&order.input, order.unsigned, ceiling))
            {
                continue;
            }
            let encoded =
                serde_json::value::to_raw_value(&(&order.input, order.unsigned, ceiling))?;
            let previous = self.orders.get(id).map_or(0, |row| row.encoded.get().len());
            let next = self
                .bytes
                .checked_sub(previous)
                .and_then(|n| n.checked_add(encoded.get().len()));
            let Some(next) = next.filter(|n| *n <= MAX_BYTES && encoded.get().len() <= MAX_VALUE)
            else {
                drop(encoded);
                return self.fallback(account);
            };
            self.orders.insert(
                *id,
                Tuple {
                    input: order.input.clone(),
                    unsigned: order.unsigned,
                    ceiling,
                    encoded,
                },
            );
            self.bytes = next;
        }
        // BTreeMap order is the same resident order used by the uncached path.
        // RawValue preserves serde_json's original tuple bytes without parsing.
        let orders: Vec<_> = self
            .orders
            .values()
            .map(|row| row.encoded.as_ref())
            .collect();
        let digest = pm_codec::sha256(&serde_json::to_vec(&(
            "authenticated-strategy-v1",
            self.summary.summary(account)?,
            &account.automation,
            orders,
        ))?);
        #[cfg(test)]
        crate::require(
            digest == account.automation_digest()?,
            "cached digest differs from reference",
        )?;
        Ok(digest)
    }

    #[cfg(test)]
    pub(crate) fn size(&self) -> (usize, usize) {
        (self.orders.len(), self.bytes)
    }
}

pub(super) fn digest(
    account: &model::Account,
    cache: Option<&mut DigestCache>,
) -> Result<[u8; 32]> {
    match cache {
        Some(cache) => cache.digest(account),
        None => account.automation_digest(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::disallowed_macros)]
    use super::*;

    #[test]
    fn signedness_and_absent_or_zero_ceiling_are_distinct_keys() {
        let input: model::Input = serde_json::from_str(
            r#"{"id":1,"token":"1234","side":"BUY","price":"0.40","size":"1","order_type":"GTD","expiration":1300,"salt":1,"timestamp_ms":1000000}"#,
        ).unwrap();
        let row = Tuple {
            encoded: serde_json::value::to_raw_value(&(&input, true, None::<i64>)).unwrap(),
            input,
            unsigned: true,
            ceiling: None,
        };
        assert!(row.matches(&row.input, true, None));
        assert!(!row.matches(&row.input, false, None));
        assert!(!row.matches(&row.input, true, Some(0)));
        assert!(!row.matches(&row.input, true, Some(408_192)));
    }
}
