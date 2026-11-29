//! Bounded group commit of independent resident-order discovery records.
//! See AUTHENTICATED_DISCOVERY_COMMITS.md; no state changes precede durability.
use super::*;
use std::collections::BTreeSet;

pub(super) const GROUP_RECORDS: usize = 32;
const GROUP_BYTES: usize = 2 << 20;

impl Engine {
    pub(super) fn record_discovery_batch(&mut self, records: &[DiscoveryRecord]) -> Result<()> {
        require(
            !records.is_empty() && records.len() <= pm_venue::TRADE_PAGE_BATCH_LIMIT,
            "discovery batch bound",
        )?;
        // Acquiring this read view checks an empty, fully committed round.
        // Drop it without reading; no earlier buffered facts can join this group.
        drop(self.writer.journal_reader()?);
        #[cfg(feature = "auto-strategy")]
        self.history.check()?;
        let mut ids = BTreeSet::new();
        let mut lengths = Vec::with_capacity(records.len());
        for record in records {
            require(ids.insert(record.id()), "duplicate discovery batch order")?;
            #[cfg(feature = "auto-strategy")]
            require(
                !self.account.execution.historical_attached(record.id()),
                "discovery batch requires resident orders",
            )?;
            self.account.validate_discovery(record)?;
            let len = payload(record)?.len();
            require(
                u32::try_from(len).is_ok_and(|n| n <= pm_codec::MAX_PAYLOAD),
                "discovery frame bound",
            )?;
            let frame = len
                .checked_add(pm_codec::HEADER_LEN)
                .ok_or(Error::Invalid("discovery frame length"))?;
            require(frame <= GROUP_BYTES, "discovery group frame bound")?;
            lengths.push(frame);
        }
        // Distinct order scopes cannot invalidate one another. This owner does
        // not process messages or callbacks between preflight, sync and apply.
        let mut group = Vec::with_capacity(GROUP_RECORDS);
        let mut bytes = 0usize;
        for (record, frame) in records.iter().zip(lengths) {
            if group.len() == GROUP_RECORDS || bytes.saturating_add(frame) > GROUP_BYTES {
                self.commit_discovery_group(&group)?;
                group.clear();
                bytes = 0;
            }
            append(&mut self.writer, 6, record)?;
            group.push(record);
            bytes = bytes
                .checked_add(frame)
                .ok_or(Error::Invalid("discovery group length"))?;
        }
        self.commit_discovery_group(&group)
    }
    fn commit_discovery_group(&mut self, records: &[&DiscoveryRecord]) -> Result<()> {
        checkpoint("before-discovery-batch-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-discovery-commit")?;
        for record in records {
            self.account.apply_discovery(record)?;
        }
        Ok(())
    }
}
