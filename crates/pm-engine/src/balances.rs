//! Journal-bound finalized balances and receipt-block ledger cuts. No balances
//! are adopted from RPC: discrepancies hold risk, never rewrite the ledger.
use crate::{model::Account, require, Error, Result};
use pm_ledger::Settlement;
use pm_reconcile::{Amounts, Fault, Reading, State};
use pm_types::{InstrumentId, TypesError};
use pm_venue::{BalanceBinding, BalanceBlock, BalanceEvidence, BalanceOutcome, BalanceSample};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Anchor {
    pub height: u64,
    pub hash: [u8; 32],
}
#[derive(Clone)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Tracking {
    pub binding: BalanceBinding,
    pub state: State,
    pub rpc_fault: Option<pm_venue::BalanceRpcFault>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Money {
    cash_micros: i64,
    share_micros: i64,
}
impl From<Amounts> for Money {
    fn from(a: Amounts) -> Self {
        Self {
            cash_micros: a.cash,
            share_micros: a.shares,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StoredReading {
    sample: BalanceSample,
    observed_at: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct View {
    gate: String,
    started_at: u64,
    as_of: u64,
    last: Option<StoredReading>,
    expected: Option<Money>,
    healthy_reads: u8,
    cash_mismatches: u8,
    share_mismatches: u8,
    recovering: bool,
    paused: bool,
    fault: Option<String>,
    rpc_fault: Option<pm_venue::BalanceRpcFault>,
}
impl Tracking {
    pub fn view(&self) -> View {
        let s = self.state.snapshot();
        View {
            gate: format!("{:?}", self.state.gate()),
            started_at: s.started_at,
            as_of: s.as_of,
            last: s.last.map(|r| StoredReading {
                sample: BalanceSample {
                    block: BalanceBlock {
                        height: r.height,
                        hash: r.hash,
                        timestamp: r.block_time,
                    },
                    cash_micros: r.balances.cash,
                    share_micros: r.balances.shares,
                },
                observed_at: r.observed_at,
            }),
            expected: s.expected.map(Money::from),
            healthy_reads: s.healthy_reads,
            cash_mismatches: s.cash_mismatches,
            share_mismatches: s.share_mismatches,
            recovering: s.recovering,
            paused: s.paused,
            fault: s.fault.map(|f| format!("{f:?}")),
            rpc_fault: self.rpc_fault,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub enum Event {
    Bind {
        at: u64,
        binding: BalanceBinding,
    },
    Round {
        at: u64,
        elapsed_ms: u64,
        evidence: Box<BalanceEvidence>,
    },
    Tick {
        at: u64,
    },
    Resume {
        at: u64,
        approval: String,
    },
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Decision {
    state: View,
    compared: Option<Money>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<[u8; 32]>,
    pub balance: Event,
    decision: Decision,
}

impl Account {
    #[cfg(test)]
    pub fn plan_balances(&self, event: Event) -> Result<Record> {
        self.plan_balances_for(self.primary.id, event)
    }
    pub fn balance_budget(&self) -> Result<Option<Amounts>> {
        self.balance_budget_for(self.primary.id)
    }
    #[cfg(test)]
    pub fn spendable(&self) -> Result<(i64, i64)> {
        self.spendable_for(self.primary.id)
    }
    /// Missing provenance holds the gate even if offsetting trades net to zero.
    pub fn balance_at_for(
        &self,
        instrument: InstrumentId,
        block: BalanceBlock,
    ) -> Result<Option<Amounts>> {
        self.instrument(instrument)?;
        let mut amounts = Amounts {
            cash: self.opening.cash,
            shares: 0,
        };
        #[cfg(feature = "auto-strategy")]
        if let Some(history) = &self.history {
            if !history.executions.supports(block) || !history.markets.supports(block) {
                return Ok(None);
            }
            let retired = history.executions.amounts(instrument);
            amounts.cash = amounts
                .cash
                .checked_add(retired.cash)
                .and_then(|n| n.checked_add(history.markets.cash_micros))
                .ok_or(TypesError::Overflow)?;
            amounts.shares = retired.shares;
        }
        for (key, trade) in self.execution.book().trades() {
            let same_instrument = trade.instrument() == instrument;
            let trade = trade.trade();
            if trade.state() != Some(Settlement::Final) {
                continue;
            }
            let Some(anchor) = self.receipt_anchors.get(key) else {
                return Ok(None);
            };
            if anchor.height == block.height && anchor.hash != block.hash {
                return Ok(None);
            }
            if anchor.height <= block.height {
                amounts.cash = amounts
                    .cash
                    .checked_add(trade.execution().cash_delta().micros())
                    .ok_or(TypesError::Overflow)?;
                if same_instrument {
                    amounts.shares = amounts
                        .shares
                        .checked_add(trade.execution().share_delta().micros())
                        .ok_or(TypesError::Overflow)?;
                }
            }
        }
        for redemption in &self.redemptions {
            if redemption.block_number == block.height && redemption.block_hash != block.hash {
                return Ok(None);
            }
            if redemption.block_number <= block.height {
                amounts.cash = amounts
                    .cash
                    .checked_add(redemption.cash_micros)
                    .ok_or(TypesError::Overflow)?;
                for row in &redemption.positions {
                    if row.instrument == instrument.bytes() {
                        amounts.shares = amounts
                            .shares
                            .checked_sub(row.shares_micros)
                            .ok_or(TypesError::Overflow)?;
                    }
                }
            }
        }
        Ok(Some(amounts))
    }
    fn next_balances(
        &self,
        instrument: InstrumentId,
        event: &Event,
    ) -> Result<(Tracking, Option<Money>)> {
        require(
            self.opening.version >= 4,
            "balances require authenticated account",
        )?;
        if let Event::Bind { at, binding } = event {
            require(
                self.instrument(instrument)?.balances.is_none(),
                "balance providers already bound",
            )?;
            binding.validate()?;
            require(
                binding.positions == self.identity.positions()?,
                "balance position ledger differs",
            )?;
            return Ok((
                Tracking {
                    binding: binding.clone(),
                    state: State::new(*at),
                    rpc_fault: None,
                },
                None,
            ));
        }
        let mut next = self
            .instrument(instrument)?
            .balances
            .clone()
            .ok_or(Error::Invalid("balance providers not bound"))?;
        let mut compared = None;
        match event {
            Event::Round {
                at,
                elapsed_ms,
                evidence,
            } => {
                let outcome = pm_venue::verify_balances(
                    evidence,
                    &next.binding,
                    self.identity.maker,
                    instrument,
                )?;
                // Scheduler stalls/suspend can outlast a runtime deadline.
                // Persist that failed attempt instead of rejecting its record,
                // and never refresh freshness with an over-budget round.
                let outcome = if *elapsed_ms > 8_000 {
                    BalanceOutcome::Fault(pm_venue::BalanceRpcFault::Deadline)
                } else {
                    outcome
                };
                next.rpc_fault = match outcome {
                    BalanceOutcome::Fault(fault) => Some(fault),
                    BalanceOutcome::Reading(_) => None,
                };
                let (reading, expected) = match outcome {
                    BalanceOutcome::Reading(sample) => (
                        Ok(Reading {
                            height: sample.block.height,
                            hash: sample.block.hash,
                            block_time: sample.block.timestamp,
                            observed_at: *at,
                            balances: Amounts {
                                cash: sample.cash_micros,
                                shares: sample.share_micros,
                            },
                        }),
                        self.balance_at_for(instrument, sample.block)?,
                    ),
                    BalanceOutcome::Fault(pm_venue::BalanceRpcFault::Disagree) => {
                        (Err(Fault::Disagree), None)
                    }
                    BalanceOutcome::Fault(_) => (Err(Fault::Unavailable), None),
                };
                compared = expected.map(Money::from);
                next.state.observe(*at, reading, expected);
            }
            Event::Tick { at } => {
                next.state.tick(*at);
            }
            Event::Resume { at, approval } => {
                require(
                    !approval.is_empty()
                        && approval.len() <= 160
                        && approval.bytes().all(|b| b.is_ascii_graphic()),
                    "balance resume approval reference",
                )?;
                require(
                    next.state.resume(*at),
                    "balance resume requires latched pause and two healthy readings",
                )?;
            }
            Event::Bind { .. } => return Err(Error::Invalid("duplicate balance binding")),
        }
        Ok((next, compared))
    }
    pub fn plan_balances_for(&self, instrument: InstrumentId, event: Event) -> Result<Record> {
        let (next, compared) = self.next_balances(instrument, &event)?;
        Ok(Record {
            instrument: self.scope(instrument)?,
            balance: event,
            decision: Decision {
                state: next.view(),
                compared,
            },
        })
    }
    pub fn apply_balances(&mut self, record: &Record) -> Result<()> {
        let instrument = self.scoped_instrument(record.instrument)?;
        let (next, compared) = self.next_balances(instrument, &record.balance)?;
        require(
            record.decision
                == Decision {
                    state: next.view(),
                    compared,
                },
            "balance decision differs from evidence",
        )?;
        #[cfg(feature = "auto-strategy")]
        if let Event::Round { at, .. } = &record.balance {
            if next.rpc_fault.is_none()
                && next
                    .state
                    .snapshot()
                    .last
                    .is_some_and(|r| r.observed_at == *at)
            {
                self.redemption_balances.insert(instrument);
            }
        }
        self.instrument_mut(instrument)?.balances = Some(next);
        Ok(())
    }
    pub fn balance_budget_for(&self, instrument: InstrumentId) -> Result<Option<Amounts>> {
        self.balance_budget_excluding(instrument, None)
    }
    pub fn balance_budget_excluding(
        &self,
        instrument: InstrumentId,
        excluded: Option<u64>,
    ) -> Result<Option<Amounts>> {
        let Some(mut funds) = self.local_balance_budget_for(instrument, excluded)? else {
            return Ok(None);
        };
        if self.opening.version == 6 {
            for id in self.instrument_ids().filter(|id| *id != instrument) {
                if self.instrument(id)?.balances.is_none() {
                    continue;
                }
                let Some(other) = self.local_balance_budget_for(id, excluded)? else {
                    return Ok(None);
                };
                funds.cash = funds.cash.min(other.cash);
            }
        }
        Ok(Some(funds))
    }
    fn local_balance_budget_for(
        &self,
        instrument: InstrumentId,
        excluded: Option<u64>,
    ) -> Result<Option<Amounts>> {
        let tracking = self
            .instrument(instrument)?
            .balances
            .as_ref()
            .ok_or(Error::Invalid("balance tracking"))?;
        let Some(sample) = tracking.state.snapshot().last else {
            return Ok(None);
        };
        if self
            .balance_at_for(
                instrument,
                BalanceBlock {
                    height: sample.height,
                    hash: sample.hash,
                    timestamp: sample.block_time,
                },
            )?
            .is_none()
        {
            return Ok(None);
        }
        let debts = self.balance_debts_excluding(instrument, sample.height, excluded)?;
        let (cash, shares) = self.available_for_excluding(instrument, excluded)?;
        Ok(tracking.state.available(Amounts { cash, shares }, debts))
    }
    #[cfg(test)]
    pub fn balance_debts_for(&self, instrument: InstrumentId, height: u64) -> Result<Amounts> {
        self.balance_debts_excluding(instrument, height, None)
    }
    pub fn balance_debts_excluding(
        &self,
        instrument: InstrumentId,
        height: u64,
        excluded: Option<u64>,
    ) -> Result<Amounts> {
        #[cfg(feature = "auto-strategy")]
        require(
            self.history.as_ref().is_none_or(|h| {
                h.executions.supports_height(height) && h.markets.supports_height(height)
            }),
            "balance cut predates retained executions",
        )?;
        self.resident_balance_debts_excluding(instrument, height, excluded)
    }
    pub(crate) fn resident_balance_debts_excluding(
        &self,
        instrument: InstrumentId,
        height: u64,
        excluded: Option<u64>,
    ) -> Result<Amounts> {
        let ledger = self.execution.book().ledger(instrument)?;
        let (held_cash, held_shares) = self
            .execution
            .available_from_excluding(instrument, 0, 0, excluded)?;
        let mut debts = Amounts {
            cash: ledger
                .settled_cash()
                .micros()
                .checked_sub(ledger.available_cash()?.micros())
                .and_then(|n| n.checked_sub(held_cash))
                .ok_or(TypesError::Overflow)?,
            shares: ledger
                .settled_shares()
                .micros()
                .checked_sub(ledger.available_shares()?.micros())
                .and_then(|n| n.checked_sub(held_shares))
                .ok_or(TypesError::Overflow)?,
        };
        for (key, trade) in self.execution.book().trades() {
            let same_instrument = trade.instrument() == instrument;
            let trade = trade.trade();
            if trade.state() != Some(Settlement::Final) {
                continue;
            }
            let anchor = self
                .receipt_anchors
                .get(key)
                .ok_or(Error::Invalid("missing receipt anchor"))?;
            if anchor.height > height {
                debts.cash = debts
                    .cash
                    .checked_sub(trade.execution().cash_delta().micros().min(0))
                    .ok_or(TypesError::Overflow)?;
                if same_instrument {
                    debts.shares = debts
                        .shares
                        .checked_sub(trade.execution().share_delta().micros().min(0))
                        .ok_or(TypesError::Overflow)?;
                }
            }
        }
        for redemption in self.redemptions.iter().filter(|r| r.block_number > height) {
            for row in &redemption.positions {
                if row.instrument == instrument.bytes() {
                    debts.shares = debts
                        .shares
                        .checked_add(row.shares_micros)
                        .ok_or(TypesError::Overflow)?;
                }
            }
        }
        Ok(debts)
    }
    pub fn spendable_for(&self, instrument: InstrumentId) -> Result<(i64, i64)> {
        self.spendable_for_excluding(instrument, None)
    }
    pub fn spendable_for_excluding(
        &self,
        instrument: InstrumentId,
        excluded: Option<u64>,
    ) -> Result<(i64, i64)> {
        self.check_spendable_gates(instrument)?;
        if self.instrument(instrument)?.authorizations.is_some() {
            let funds = self
                .authorization_budget_excluding(instrument, excluded)?
                .ok_or(Error::Invalid("authorization gate holds new orders"))?;
            return Ok((funds.cash, funds.shares));
        }
        if self.instrument(instrument)?.balances.is_none() {
            return self.available_for_excluding(instrument, excluded);
        }
        let funds = self
            .balance_budget_excluding(instrument, excluded)?
            .ok_or(Error::Invalid("balance gate holds new orders"))?;
        Ok((funds.cash, funds.shares))
    }
    pub(crate) fn check_spendable_gates(&self, instrument: InstrumentId) -> Result<()> {
        let asset = self.instrument(instrument)?;
        require(
            self.opening.version != 6
                || (asset.balances.is_some() && asset.authorizations.is_some()),
            "portfolio qualification not bound",
        )?;
        require(self.market_ready_for(instrument)?, "market metadata held")?;
        require(self.clock_ready(), "exchange clock held")
    }
}
