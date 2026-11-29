//! Exclusive offline import: RPC acquisition grants no signing or send authority.
//! One committed record suffices for crash recovery and exact duplicate handling.
use super::*;
impl Engine {
    pub(super) fn import_redemption(&mut self, tx: &str, providers: &Path) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Providers {
            providers: [String; 2],
        }
        let providers: Providers = serde_json::from_slice(&read_input(providers)?)?;
        let tx = hex::decode(
            tx.strip_prefix("0x")
                .ok_or(Error::Invalid("transaction hash"))?,
        )
        .map_err(|_| Error::Invalid("transaction hash"))?
        .try_into()
        .map_err(|_| Error::Invalid("transaction hash"))?;
        self.record_redemption(pm_venue::fetch_receipt(&providers.providers, tx)?)
    }
    pub(super) fn record_redemption(&mut self, evidence: pm_venue::ReceiptEvidence) -> Result<()> {
        #[cfg(feature = "auto-strategy")]
        if self
            .history
            .checked_cold_redemption(&self.account, &evidence)?
        {
            return Ok(());
        }
        let record = self.account.redemption_record(evidence)?;
        if self
            .account
            .redemptions
            .iter()
            .any(|r| r.transaction == record.decision.transaction)
        {
            return Ok(());
        }
        require(
            payload(&record)?.len() <= 950_000,
            "redemption record bound",
        )?;
        append(&mut self.writer, 13, &record)?;
        checkpoint("before-redemption-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-redemption-commit")?;
        self.account.apply_redemption(&record)
    }
}
