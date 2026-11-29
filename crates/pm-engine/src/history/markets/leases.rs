//! One closed asset overlay is scoped to one historical order operation.
use super::*;

impl Cache {
    pub(in crate::history) fn open_inventory(
        &mut self,
        account: &mut Account,
        token: InstrumentId,
    ) -> Result<Option<(InstrumentId, i64)>> {
        if account.instrument_ids().any(|id| id == token) {
            return Ok(None);
        }
        require(
            account.historical_instrument.is_none(),
            "historical inventory already attached",
        )?;
        let c = self
            .market_get(account, Key::Instrument(token.bytes()))?
            .ok_or(Error::Invalid("unknown historical instrument"))?;
        self.poisoned = true;
        let asset = c
            .assets
            .iter()
            .find(|a| a.config.state().is_ok_and(|a| a.id == token))
            .ok_or(Error::Invalid("historical asset identity"))?;
        let state = asset.config.state()?;
        account
            .execution
            .attach_inventory(token, asset.share_fees)?;
        account.historical_instrument = Some(state);
        self.poisoned = false;
        Ok(Some((token, asset.share_fees)))
    }
    pub(in crate::history) fn close_inventory(
        &mut self,
        account: &mut Account,
        inventory: Option<(InstrumentId, i64)>,
    ) -> Result<()> {
        let Some((token, fees)) = inventory else {
            return Ok(());
        };
        self.poisoned = true;
        require(
            account
                .historical_instrument
                .as_ref()
                .is_some_and(|a| a.id == token),
            "historical asset close identity",
        )?;
        account.execution.detach_inventory(token, fees)?;
        account.historical_instrument = None;
        self.poisoned = false;
        Ok(())
    }
    pub fn checked_cold_redemption(
        &mut self,
        account: &Account,
        evidence: &pm_venue::ReceiptEvidence,
    ) -> Result<bool> {
        if account
            .history
            .as_ref()
            .is_none_or(|h| h.markets.redemptions == 0)
        {
            return Ok(false);
        }
        let Some(c) = self.market_get(account, Key::Conversion(evidence.transaction))? else {
            return Ok(false);
        };
        let instruments = c
            .assets
            .iter()
            .map(|a| a.config.state().map(|s| s.id))
            .collect::<Result<Vec<_>>>()?;
        let checked = pm_venue::verify_redemption(
            evidence,
            &pm_venue::ExpectedRedemption {
                wallet: account.identity.maker,
                exchange: account.identity.exchange,
                instruments: &instruments,
            },
        )?;
        for position in &checked.positions {
            let asset = c
                .assets
                .iter()
                .find(|a| {
                    a.config
                        .state()
                        .is_ok_and(|s| s.id.bytes() == position.instrument)
                })
                .ok_or(Error::Invalid("historical conversion instrument"))?;
            require(
                evidence
                    .readings
                    .iter()
                    .all(|r| asset.balance_binding.providers.contains(&r.provider)),
                "historical conversion providers",
            )?;
        }
        require(
            c.redemptions.contains(&checked),
            "historical conversion changed finalized evidence",
        )?;
        Ok(true)
    }
}
