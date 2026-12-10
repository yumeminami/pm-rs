//! Fallible transaction previews contain data only, never linear reservation tokens.
use crate::{
    model::{Account, OrderData},
    require, Error, Result,
};
impl Account {
    pub(crate) fn automation_snapshot(&self) -> Result<Self> {
        require(
            self.opening.version == 6
                && self.execution.orders().len() <= 512
                && self.historical_instrument.is_none(),
            "automation requires bounded portfolio account",
        )?;
        let execution = self.execution.snapshot_with(|o| {
            require(o.reservation.is_none(), "cannot copy linear reservation")?;
            Ok(OrderData {
                verify_match: o.verify_match,
                last_match_seq: o.last_match_seq,
                unsigned: o.unsigned,
                owner_ref: o.owner_ref.clone(),
                prepared_request: o.prepared_request.clone(),
                cancel_request: o.cancel_request.clone(),
                identity: o.identity,
                input: o.input.clone(),
                intent: o.intent,
                hash: o.hash,
                reservation: None,
                version: o.version,
                receipt_source: o.receipt_source,
                discovery: o.discovery.clone(),
            })
        })?;
        Ok(Self {
            historical_instrument: None,
            automation: self.automation.clone(),
            history: self.history.clone(),
            primary: self.primary.clone(),
            additional: self.additional.clone(),
            runtime: self.runtime.clone(),
            clock: self.clock.clone(),
            identity: self.identity,
            opening: self.opening.clone(),
            ledger: self.ledger,
            execution,
            alarm: self.alarm,
            receipt_anchors: self.receipt_anchors.clone(),
            redemptions: self.redemptions.clone(),
            redemption_work: self.redemption_work.clone(),
            redemption_balances: self.redemption_balances.clone(),
        })
    }
    pub fn automation_digest(&self) -> Result<[u8; 32]> {
        // The summary covers ledger money, holds, qualification and runtime.
        // Include complete policy state and order inputs for unsigned identities.
        let orders: Vec<_> = self
            .execution
            .orders()
            .values()
            .map(|o| {
                (
                    &o.input,
                    o.unsigned,
                    o.core().risk().ceiling().map(|n| n.micros()),
                )
            })
            .collect();
        Ok(pm_codec::sha256(&serde_json::to_vec(&(
            "authenticated-strategy-v1",
            self.summary(false)?,
            &self.automation,
            orders,
        ))?))
    }
    pub(super) fn automation_state(&self) -> Result<&super::State> {
        self.automation
            .as_ref()
            .ok_or(Error::Invalid("automation not bound"))
    }
    pub(super) fn automation_mut(&mut self) -> Result<&mut super::State> {
        self.automation
            .as_mut()
            .ok_or(Error::Invalid("automation not bound"))
    }
}
