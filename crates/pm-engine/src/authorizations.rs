//! Durable Begin invalidates previous permissions before credentials or RPC are
//! touched. Only a matching completed read can reopen this additional gate.
use crate::{model::Account, require, Error, Result};
use pm_reconcile::Amounts;
use pm_types::InstrumentId;
use pm_venue::{
    AuthorizationBinding, AuthorizationContext, AuthorizationEvidence, AuthorizationOutcome,
    AuthorizationReading, BalanceBlock, BalanceRpcFault,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Fault {
    ChallengeUnavailable,
    Pending,
    Clock,
    Stale,
    WalletRejected,
    Rpc(BalanceRpcFault),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Completion {
    context: AuthorizationContext,
    at: u64,
    reading: AuthorizationReading,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tracking {
    pub binding: AuthorizationBinding,
    pub as_of: u64,
    generation: u64,
    pending: Option<AuthorizationContext>,
    completed: Option<Completion>,
    /// Format 6 retains shared restrictions across a token-specific refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared: Option<Completion>,
    fault: Option<Fault>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub enum Event {
    Bind {
        at: u64,
        binding: AuthorizationBinding,
    },
    Begin {
        at: u64,
        context: AuthorizationContext,
    },
    Round {
        at: u64,
        elapsed_ms: u64,
        evidence: Box<AuthorizationEvidence>,
    },
    Unavailable {
        at: u64,
        generation: u64,
    },
    Tick {
        at: u64,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<[u8; 32]>,
    pub authorization: Event,
    decision: Tracking,
}
impl Tracking {
    #[cfg(feature = "auto-strategy")]
    pub(crate) fn retained_blocks(&self) -> impl Iterator<Item = BalanceBlock> + '_ {
        self.pending
            .iter()
            .map(|p| p.block)
            .chain(self.completed.iter().map(|c| c.context.block))
            .chain(self.shared.iter().map(|c| c.context.block))
    }
    fn tick(&mut self, at: u64) -> bool {
        if at < self.as_of {
            self.fault = Some(Fault::Clock);
            self.completed = None;
            self.pending = None;
            return false;
        }
        self.as_of = at;
        if self
            .completed
            .as_ref()
            .is_some_and(|c| at.saturating_sub(c.at) > pm_reconcile::FRESH_SECONDS)
        {
            self.fault = Some(Fault::Stale);
        }
        true
    }
}
impl Account {
    #[cfg(test)]
    pub fn authorization_context(&self) -> Result<AuthorizationContext> {
        self.authorization_context_for(self.primary.id)
    }
    #[cfg(test)]
    pub fn plan_authorizations(&self, event: Event) -> Result<Record> {
        self.plan_authorizations_for(self.primary.id, event)
    }
    pub fn authorization_budget(&self) -> Result<Option<Amounts>> {
        self.authorization_budget_for(self.primary.id)
    }
    #[cfg(test)]
    pub fn authorization_summary(&self) -> Result<serde_json::Value> {
        self.authorization_summary_for(self.primary.id)
    }
    fn qualified_block(&self, instrument: InstrumentId) -> Result<BalanceBlock> {
        require(
            self.balance_budget_for(instrument)?.is_some(),
            "authorization requires qualified funds",
        )?;
        self.sampled_balance_block(instrument)
    }
    fn sampled_balance_block(&self, instrument: InstrumentId) -> Result<BalanceBlock> {
        let sample = self
            .instrument(instrument)?
            .balances
            .as_ref()
            .and_then(|b| b.state.snapshot().last)
            .ok_or(Error::Invalid("authorization balance sample"))?;
        Ok(BalanceBlock {
            height: sample.height,
            hash: sample.hash,
            timestamp: sample.block_time,
        })
    }
    pub fn authorization_context_for(
        &self,
        instrument: InstrumentId,
    ) -> Result<AuthorizationContext> {
        let generation = self
            .instrument(instrument)?
            .authorizations
            .as_ref()
            .ok_or(Error::Invalid("authorization not bound"))?
            .generation
            .checked_add(1)
            .ok_or(Error::Invalid("authorization generation overflow"))?;
        Ok(AuthorizationContext {
            exchange: self.identity.exchange,
            maker: self.identity.maker,
            signer: self.identity.signer,
            signature_type: self.identity.signature_type,
            wallet_signer: self.identity.wallet_signer,
            token: instrument.bytes(),
            block: self.qualified_block(instrument)?,
            generation,
        })
    }
    fn next_authorizations(&self, instrument: InstrumentId, event: &Event) -> Result<Tracking> {
        require(
            self.opening.version >= 4,
            "authorization requires authenticated account",
        )?;
        if let Event::Bind { at, binding } = event {
            require(
                self.instrument(instrument)?.authorizations.is_none(),
                "authorization already bound",
            )?;
            binding.validate()?;
            require(
                binding.version == self.identity.wallet_signer.authorization_version(),
                "authorization signer policy differs",
            )?;
            require(
                self.instrument(instrument)?
                    .balances
                    .as_ref()
                    .is_some_and(|b| b.binding == binding.balances),
                "authorization balance providers differ",
            )?;
            return Ok(Tracking {
                binding: binding.clone(),
                as_of: *at,
                generation: 0,
                pending: None,
                completed: None,
                shared: None,
                fault: Some(Fault::Pending),
            });
        }
        let mut next = self
            .instrument(instrument)?
            .authorizations
            .clone()
            .ok_or(Error::Invalid("authorization not bound"))?;
        match event {
            Event::Begin { at, context } => {
                require(
                    *context == self.authorization_context_for(instrument)?,
                    "authorization challenge context differs",
                )?;
                context.validate()?;
                require(*at >= next.as_of, "authorization begin clock rollback")?;
                next.tick(*at);
                next.generation = context.generation;
                next.pending = Some(*context);
                next.completed = None;
                next.fault = Some(Fault::Pending);
            }
            Event::Round {
                at,
                elapsed_ms,
                evidence,
            } => {
                let context = next
                    .pending
                    .ok_or(Error::Invalid("authorization round without Begin"))?;
                let outcome = pm_venue::verify_authorizations(evidence, &next.binding, &context)?;
                if next.tick(*at) {
                    let outcome = if *elapsed_ms > 8_000 {
                        AuthorizationOutcome::Fault(BalanceRpcFault::Deadline)
                    } else {
                        outcome
                    };
                    match outcome {
                        AuthorizationOutcome::Reading(reading) => {
                            next.fault = (!reading.wallet_valid).then_some(Fault::WalletRejected);
                            next.completed = Some(Completion {
                                context,
                                at: *at,
                                reading,
                            });
                            if self.opening.version == 6 {
                                next.shared = next.completed.clone();
                            }
                        }
                        AuthorizationOutcome::Fault(fault) => next.fault = Some(Fault::Rpc(fault)),
                    }
                }
                next.pending = None;
            }
            Event::Tick { at } => {
                next.tick(*at);
            }
            Event::Unavailable { at, generation } => {
                require(
                    next.pending.is_some_and(|c| c.generation == *generation),
                    "authorization failure generation",
                )?;
                if next.tick(*at) {
                    next.fault = Some(Fault::ChallengeUnavailable);
                }
                next.pending = None;
                next.completed = None;
            }
            Event::Bind { .. } => return Err(Error::Invalid("duplicate authorization binding")),
        }
        Ok(next)
    }
    pub fn plan_authorizations_for(
        &self,
        instrument: InstrumentId,
        authorization: Event,
    ) -> Result<Record> {
        Ok(Record {
            instrument: self.scope(instrument)?,
            decision: self.next_authorizations(instrument, &authorization)?,
            authorization,
        })
    }
    pub fn apply_authorizations(&mut self, record: &Record) -> Result<()> {
        let instrument = self.scoped_instrument(record.instrument)?;
        let next = self.next_authorizations(instrument, &record.authorization)?;
        require(
            next == record.decision,
            "authorization decision differs from evidence",
        )?;
        self.instrument_mut(instrument)?.authorizations = Some(next);
        Ok(())
    }
    pub fn authorization_budget_for(&self, instrument: InstrumentId) -> Result<Option<Amounts>> {
        self.authorization_budget_excluding(instrument, None)
    }
    fn authorization_debts_excluding(
        &self,
        instrument: InstrumentId,
        block: BalanceBlock,
        excluded: Option<u64>,
    ) -> Result<Option<Amounts>> {
        let debts = self.resident_balance_debts_excluding(instrument, block.height, excluded)?;
        #[cfg(feature = "auto-strategy")]
        if let Some(history) = &self.history {
            if !history.markets.supports(block) {
                return Ok(None);
            }
            let Some(old) = history.executions.authorization_debts(instrument, block) else {
                return Ok(None);
            };
            return Ok(Some(Amounts {
                cash: debts
                    .cash
                    .checked_add(old.cash)
                    .ok_or(Error::Invalid("authorization archived cash debit"))?,
                shares: debts
                    .shares
                    .checked_add(old.shares)
                    .ok_or(Error::Invalid("authorization archived share debit"))?,
            }));
        }
        Ok(Some(debts))
    }
    pub fn authorization_budget_excluding(
        &self,
        instrument: InstrumentId,
        excluded: Option<u64>,
    ) -> Result<Option<Amounts>> {
        let tracking = self
            .instrument(instrument)?
            .authorizations
            .as_ref()
            .ok_or(Error::Invalid("authorization not bound"))?;
        let Some(completed) = &tracking.completed else {
            return Ok(None);
        };
        if tracking.fault.is_some() || tracking.pending.is_some() || !completed.reading.wallet_valid
        {
            return Ok(None);
        }
        let Some(funds) = self.balance_budget_excluding(instrument, excluded)? else {
            return Ok(None);
        };
        let balances = self
            .instrument(instrument)?
            .balances
            .as_ref()
            .ok_or(Error::Invalid("authorization balances"))?;
        let at = tracking.as_of.max(balances.state.snapshot().as_of);
        if at < completed.at
            || at.saturating_sub(completed.at) > pm_reconcile::FRESH_SECONDS
            || self.sampled_balance_block(instrument)? != completed.context.block
        {
            return Ok(None);
        }
        let Some(debts) =
            self.authorization_debts_excluding(instrument, completed.context.block, excluded)?
        else {
            return Ok(None);
        };
        require(debts.nonnegative(), "negative authorization debts")?;
        let mut budget = Amounts {
            cash: funds.cash.min(
                completed
                    .reading
                    .cash_cap()
                    .saturating_sub(debts.cash)
                    .max(0),
            ),
            shares: if completed.reading.sell_approved {
                funds.shares
            } else {
                0
            },
        };
        if self.opening.version == 6 {
            for id in self.instrument_ids() {
                let Some(shared) = self
                    .instrument(id)?
                    .authorizations
                    .as_ref()
                    .and_then(|a| a.shared.as_ref())
                else {
                    continue;
                };
                let Some(debts) =
                    self.authorization_debts_excluding(id, shared.context.block, excluded)?
                else {
                    return Ok(None);
                };
                require(debts.nonnegative(), "negative shared authorization debts")?;
                budget.cash = budget
                    .cash
                    .min(shared.reading.cash_cap().saturating_sub(debts.cash).max(0));
                if !shared.reading.sell_approved {
                    budget.shares = 0;
                }
            }
        }
        Ok(Some(budget))
    }
    #[cfg(test)]
    pub fn authorization_summary_for(&self, instrument: InstrumentId) -> Result<serde_json::Value> {
        self.authorization_summary_with_budget(
            instrument,
            self.authorization_budget_for(instrument)?,
        )
    }
    pub(crate) fn authorization_summary_with_budget(
        &self,
        instrument: InstrumentId,
        budget: Option<Amounts>,
    ) -> Result<serde_json::Value> {
        let tracking = self
            .instrument(instrument)?
            .authorizations
            .as_ref()
            .ok_or(Error::Invalid("authorization not bound"))?;
        Ok(
            serde_json::json!({"state":tracking,"gate":if budget.is_some() { "Checked" } else { "Held" },"budget":budget.map(|b|serde_json::json!({"cash_micros":b.cash,"share_micros":b.shares}))}),
        )
    }
}
