//! External conversion facts are verified twice: before commit and on replay.
//! Preserve block cuts, exact amounts and transaction identity for shared balances.
use crate::{model::Account, require, Error, Result};
use pm_types::{InstrumentId, Micros};
use pm_venue::{ConfirmedRedemption, ExpectedRedemption, ReceiptEvidence};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub redemption_version: u8,
    pub evidence: Box<ReceiptEvidence>,
    pub decision: ConfirmedRedemption,
}
/// Omit the up-to-1024 log indices in each durable decision from control output.
/// At most 256 total positions can be converted before instrument retirement.
#[derive(Serialize)]
pub struct View {
    block_hash: [u8; 32],
    block_number: u64,
    cash_micros: i64,
    positions: Vec<pm_venue::ConvertedPosition>,
    transaction: [u8; 32],
}
impl From<&ConfirmedRedemption> for View {
    fn from(r: &ConfirmedRedemption) -> Self {
        Self {
            block_hash: r.block_hash,
            block_number: r.block_number,
            cash_micros: r.cash_micros,
            positions: r.positions.clone(),
            transaction: r.transaction,
        }
    }
}
impl Account {
    pub fn checked_redemption(&self, evidence: &ReceiptEvidence) -> Result<ConfirmedRedemption> {
        require(
            self.opening.version >= 4,
            "redemption requires authenticated account",
        )?;
        let instruments: Vec<_> = self.instrument_ids().collect();
        let checked = pm_venue::verify_redemption(
            evidence,
            &ExpectedRedemption {
                wallet: self.identity.maker,
                exchange: self.identity.exchange,
                instruments: &instruments,
            },
        )?;
        #[cfg(feature = "auto-strategy")]
        self.check_redemption_work_receipt(&checked)?;
        for row in &checked.positions {
            let id = InstrumentId::new(row.instrument)?;
            let tracking = self
                .instrument(id)?
                .balances
                .as_ref()
                .ok_or(Error::Invalid("redemption balance providers not bound"))?;
            require(
                evidence
                    .readings
                    .iter()
                    .all(|r| tracking.binding.providers.contains(&r.provider)),
                "redemption providers differ from balance binding",
            )?;
        }
        if let Some(old) = self
            .redemptions
            .iter()
            .find(|r| r.transaction == checked.transaction)
        {
            require(*old == checked, "redemption changed finalized evidence")?;
            return Ok(checked);
        }
        require(
            self.redemptions.len() < crate::instruments::LIMIT,
            "redemption history capacity",
        )?;
        require(
            !self.financial_pending(),
            "redemption has pending execution evidence",
        )?;
        // A later retained cut cannot establish that all affected fills preceded
        // this conversion; never guess an older balance from aggregate history.
        #[cfg(feature = "auto-strategy")]
        require(
            self.history.as_ref().is_none_or(|h| {
                let block = pm_venue::BalanceBlock {
                    height: checked.block_number,
                    hash: checked.block_hash,
                    timestamp: 0,
                };
                h.executions.supports(block) && h.markets.supports(block)
            }),
            "redemption predates retained execution cut",
        )?;
        let positions = self.redemption_positions(&checked)?;
        for (key, row) in self.execution.book().trades() {
            if !positions.iter().any(|(id, _)| *id == row.instrument()) {
                continue;
            }
            if row.trade().state() == Some(pm_ledger::Settlement::Reversed) {
                continue;
            }
            let anchor = self
                .receipt_anchors
                .get(key)
                .ok_or(Error::Invalid("redemption lacks fill provenance"))?;
            require(
                anchor.height < checked.block_number
                    || (anchor.height == checked.block_number && anchor.hash == checked.block_hash),
                "redemption precedes affected execution",
            )?;
        }
        self.execution
            .preview_conversion(&positions, Micros::new(checked.cash_micros))?;
        #[cfg(feature = "auto-strategy")]
        self.redemption_scan_generations(&checked)?;
        Ok(checked)
    }
    #[cfg(feature = "auto-strategy")]
    fn redemption_scan_generations(
        &self,
        checked: &ConfirmedRedemption,
    ) -> Result<Vec<(InstrumentId, u64)>> {
        let Some(history) = self.history.as_ref().filter(|h| h.markets.enabled) else {
            return Ok(Vec::new());
        };
        checked
            .positions
            .iter()
            .map(|p| {
                let id = InstrumentId::new(p.instrument)?;
                Ok((id, history.next_generation(id)?))
            })
            .collect()
    }
    fn redemption_positions(
        &self,
        checked: &ConfirmedRedemption,
    ) -> Result<Vec<(InstrumentId, Micros)>> {
        checked
            .positions
            .iter()
            .map(|p| {
                Ok((
                    InstrumentId::new(p.instrument)?,
                    Micros::new(p.shares_micros),
                ))
            })
            .collect()
    }
    pub fn redemption_record(&self, evidence: ReceiptEvidence) -> Result<Record> {
        let decision = self.checked_redemption(&evidence)?;
        Ok(Record {
            redemption_version: 1,
            evidence: Box::new(evidence),
            decision,
        })
    }
    pub fn apply_redemption(&mut self, record: &Record) -> Result<()> {
        require(record.redemption_version == 1, "redemption record version")?;
        let checked = self.checked_redemption(&record.evidence)?;
        require(
            record.decision == checked,
            "redemption decision differs from evidence",
        )?;
        if self
            .redemptions
            .iter()
            .any(|r| r.transaction == checked.transaction)
        {
            return Ok(());
        }
        #[cfg(feature = "auto-strategy")]
        let scans = self.redemption_scan_generations(&checked)?;
        self.execution.convert_inventory(
            &self.redemption_positions(&checked)?,
            Micros::new(checked.cash_micros),
        )?;
        #[cfg(feature = "auto-strategy")]
        if let Some(history) = &mut self.history {
            // A head pass begun before conversion cannot qualify retirement.
            // Enrollment versions this new invalidation without changing old replay.
            for (id, generation) in scans {
                history.signed(id, generation);
            }
        }
        self.redemptions.push(checked);
        Ok(())
    }
}
