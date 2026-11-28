//! Trusted normalized execution inputs, raw evidence and deterministic decisions.
//! File import is an offline recorder boundary, not live venue authentication.
//! Each decision changes the execution index, balances and order counters together.
use crate::{
    model::{bounded_notional, Account, ExecutionStats},
    require, Error, Result,
};
use pm_ledger::{Effect, Evidence, Execution, ExecutionKey, Settlement};
use pm_types::{InstrumentId, Micros, Qty, Side, TypesError};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionInput {
    pub id: u64,
    pub order_hash: String,
    pub trade_id: String,
    pub token: String,
    pub side: String,
    pub collateral_micros: i64,
    pub quantity_micros: i64,
    pub cash_fee_micros: i64,
    pub share_fee_micros: i64,
    pub status: String,
    pub source: String,
    pub evidence_id: String,
}
impl ExecutionInput {
    fn terms(&self, side: Side) -> Result<Execution> {
        Ok(Execution::new(
            side,
            Micros::new(self.collateral_micros),
            Qty::new(self.quantity_micros)?,
            Micros::new(self.cash_fee_micros),
            Micros::new(self.share_fee_micros),
        )?)
    }
    fn state(&self) -> Result<Settlement> {
        match self.status.as_str() {
            "provisional" => Ok(Settlement::Provisional),
            "final" => Ok(Settlement::Final),
            "reversed" => Ok(Settlement::Reversed),
            _ => Err(Error::Invalid("execution status")),
        }
    }
    fn source(&self) -> Result<Evidence> {
        match self.source.as_str() {
            "direct" => Ok(Evidence::Direct),
            "stream" => Ok(Evidence::Stream),
            _ => Err(Error::Invalid("execution source")),
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawExecution {
    pub body: Vec<u8>,
    pub sha256: [u8; 32],
    #[serde(default)]
    pub receipt: Option<Box<pm_venue::ReceiptEvidence>>,
}
impl RawExecution {
    pub fn new(body: Vec<u8>) -> Result<Self> {
        let result = Self {
            sha256: pm_codec::sha256(&body),
            body,
            receipt: None,
        };
        result.input()?;
        Ok(result)
    }
    pub fn input(&self) -> Result<ExecutionInput> {
        require(
            self.body.len() <= 16_384 && self.sha256 == pm_codec::sha256(&self.body),
            "execution evidence bytes",
        )?;
        Ok(serde_json::from_slice(&self.body)?)
    }
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionDecision {
    pub evidence_seq: u64,
    pub input: ExecutionInput,
    pub outcome: String,
    pub fault: Option<String>,
    pub counters: ExecutionStats,
    pub reconcile_needed: bool,
    pub void_order: bool,
    pub alarm: bool,
    #[serde(default)]
    pub receipt: bool,
}
// These error strings are already stored in format-2/3/4/5 execution decisions.
// Adapt the old schema only; all booking now goes through PortfolioBook.
fn legacy_execution_error(error: pm_ledger::PortfolioError) -> Error {
    match error {
        pm_ledger::PortfolioError::Settlement(error) => Error::Settlement(error),
        pm_ledger::PortfolioError::Capacity => {
            Error::Settlement(pm_ledger::SettlementError::Capacity)
        }
        other => Error::Portfolio(other),
    }
}
fn effect_name(effect: Effect) -> &'static str {
    match effect {
        Effect::Applied => "applied",
        Effect::Unchanged => "unchanged",
        Effect::VerifyDirectly => "verify-directly",
        Effect::IgnoredLate => "ignored-late",
    }
}

impl Account {
    fn checked_receipt(
        &self,
        id: u64,
        evidence: &pm_venue::ReceiptEvidence,
    ) -> Result<pm_venue::ConfirmedReceipt> {
        require(
            self.opening.version >= 2,
            "receipt requires execution accounting",
        )?;
        let order = self
            .orders
            .get(&id)
            .ok_or(Error::Invalid("unknown receipt order"))?;
        require(
            order.receipt_source != Some(false),
            "cannot mix receipt and normalized executions",
        )?;
        let checked = pm_venue::verify_receipt(
            evidence,
            &pm_venue::ExpectedReceipt {
                order_hash: order.hash,
                wallet: self.identity.maker,
                exchange: self.identity.exchange,
                instrument: order.intent.instrument(),
                side: order.intent.side(),
                builder: self.identity.builder,
                metadata: self.identity.metadata,
            },
        )?;
        let trade_id = format!(
            "{}{}",
            self.identity.receipt_prefix(),
            hex::encode(checked.transaction)
        );
        let key = ExecutionKey::new(order.intent.id(), trade_id.as_bytes())?;
        require(
            self.receipt_anchors.get(&key).is_none_or(|anchor| {
                anchor.height == checked.block_number && anchor.hash == checked.block_hash
            }),
            "receipt changed finalized anchor",
        )?;
        Ok(checked)
    }
    pub fn receipt_input(
        &self,
        id: u64,
        evidence: &pm_venue::ReceiptEvidence,
    ) -> Result<ExecutionInput> {
        let checked = self.checked_receipt(id, evidence)?;
        let order = self
            .orders
            .get(&id)
            .ok_or(Error::Invalid("unknown receipt order"))?;
        Ok(ExecutionInput {
            id,
            order_hash: format!("0x{}", hex::encode(order.hash)),
            trade_id: format!(
                "{}{}",
                self.identity.receipt_prefix(),
                hex::encode(checked.transaction)
            ),
            token: order.input.token.clone(),
            side: order.input.side.clone(),
            collateral_micros: checked.collateral_micros,
            quantity_micros: checked.quantity_micros,
            cash_fee_micros: checked.cash_fee_micros,
            share_fee_micros: 0,
            status: "final".into(),
            source: "direct".into(),
            evidence_id: format!(
                "receipt:{}",
                hex::encode(pm_codec::sha256(&serde_json::to_vec(evidence)?))
            ),
        })
    }
    pub fn apply_execution_evidence(
        &mut self,
        decision: &ExecutionDecision,
        raw: &RawExecution,
    ) -> Result<()> {
        let anchor = if decision.fault.is_none() {
            raw.receipt
                .as_ref()
                .map(|evidence| -> Result<_> {
                    let checked = self.checked_receipt(decision.input.id, evidence)?;
                    Ok((
                        ExecutionKey::new(
                            pm_types::IntentId::new(decision.input.id)?,
                            decision.input.trade_id.as_bytes(),
                        )?,
                        crate::balances::Anchor {
                            height: checked.block_number,
                            hash: checked.block_hash,
                        },
                    ))
                })
                .transpose()?
        } else {
            None
        };
        self.apply_execution(decision)?;
        if let Some((key, anchor)) = anchor {
            self.receipt_anchors.insert(key, anchor);
        }
        Ok(())
    }
    pub fn plan_execution(&self, seq: u64, raw: &RawExecution) -> Result<ExecutionDecision> {
        require(
            self.opening.version >= 2,
            "execution evidence requires execution accounting",
        )?;
        let input = raw.input()?;
        let order = self
            .orders
            .get(&input.id)
            .ok_or(Error::Invalid("unknown execution order"))?;
        require(
            order
                .receipt_source
                .is_none_or(|source| source == raw.receipt.is_some()),
            "cannot mix receipt and normalized executions",
        )?;
        if let Some(receipt) = &raw.receipt {
            require(
                input == self.receipt_input(input.id, receipt)?,
                "execution differs from receipt",
            )?;
        }
        let hash = hex::decode(
            input
                .order_hash
                .strip_prefix("0x")
                .ok_or(Error::Invalid("execution hash"))?,
        )
        .map_err(|_| Error::Invalid("execution hash"))?;
        require(
            hash == order.hash
                && InstrumentId::from_decimal_str(&input.token)? == order.intent.instrument()
                && input.side == order.input.side,
            "execution identity",
        )?;
        require(
            !input.evidence_id.is_empty()
                && input.evidence_id.len() <= 256
                && input.evidence_id.bytes().all(|b| b.is_ascii_graphic()),
            "execution evidence id",
        )?;
        let key = ExecutionKey::new(order.intent.id(), input.trade_id.as_bytes())?;
        let terms = input.terms(order.intent.side())?;
        let (reported, source) = (input.state()?, input.source()?);
        let mut decision = ExecutionDecision {
            evidence_seq: seq,
            input,
            outcome: "rejected".into(),
            fault: None,
            counters: order.executed,
            reconcile_needed: order.reconcile_needed,
            void_order: false,
            alarm: false,
            receipt: raw.receipt.is_some(),
        };
        let projection =
            self.executions
                .projected(order.intent.instrument(), key, terms, reported, source);
        let planned = (|| -> Result<_> {
            let change = projection.map_err(legacy_execution_error)?;
            let ledger = change.ledger();
            let effect = change.effect();
            let first = change.is_new();
            let reversed = change.reversed();
            let mut counters = order.executed;
            if first {
                if order.intent.budget().is_some() {
                    counters.gross_cash = Some(
                        counters
                            .gross_cash
                            .unwrap_or(0)
                            .checked_add(decision.input.collateral_micros)
                            .ok_or(TypesError::Overflow)?,
                    );
                }
                counters.gross = counters
                    .gross
                    .checked_add(decision.input.quantity_micros)
                    .ok_or(TypesError::Overflow)?;
                counters.cash_fees = counters
                    .cash_fees
                    .checked_add(decision.input.cash_fee_micros)
                    .ok_or(TypesError::Overflow)?;
                counters.share_fees = counters
                    .share_fees
                    .checked_add(decision.input.share_fee_micros)
                    .ok_or(TypesError::Overflow)?;
                if change.state() != Some(Settlement::Reversed) {
                    counters.net = counters
                        .net
                        .checked_add(decision.input.quantity_micros)
                        .ok_or(TypesError::Overflow)?;
                }
            }
            if reversed {
                if !first {
                    counters.net = counters
                        .net
                        .checked_sub(decision.input.quantity_micros)
                        .ok_or(TypesError::Overflow)?;
                }
                counters.reversed = counters
                    .reversed
                    .checked_add(1)
                    .ok_or(TypesError::Overflow)?;
            }
            let reconcile = order.reconcile_needed || reversed;
            let (cash, shares) = self.available_after(
                ledger.available_cash()?.micros(),
                ledger.available_shares()?.micros(),
                Some((order.input.id, counters, reconcile)),
            )?;
            let limit = if let Some(b) = order.intent.budget() {
                b.cash_limit(pm_types::Qty::new(decision.input.quantity_micros)?)?
                    .micros()
            } else {
                bounded_notional(
                    order.intent.price(),
                    decision.input.quantity_micros,
                    order.intent.side() == Side::Buy,
                )?
            };
            let worse_price = match order.intent.side() {
                Side::Buy => decision.input.collateral_micros > limit,
                Side::Sell => decision.input.collateral_micros < limit,
            };
            let overfill = match order.intent.budget() {
                Some(b) => counters.gross_cash.unwrap_or(0) > b.cash().micros(),
                None => counters.gross > order.intent.signed_shares().micros(),
            };
            let alarm = overfill
                || counters.cash_fees > order.input.cash_fee_cap
                || counters.share_fees > order.input.share_fee_cap
                || cash < 0
                || shares < 0
                || worse_price
                || counters.reversed >= 3;
            Ok((counters, reconcile, reversed, alarm, effect))
        })();
        match planned {
            Ok((counters, reconcile, reversed, alarm, effect)) => {
                decision.counters = counters;
                decision.reconcile_needed = reconcile;
                decision.void_order = reversed;
                decision.alarm = alarm;
                decision.outcome = effect_name(effect).into();
            }
            Err(e) => {
                decision.alarm = true;
                decision.fault = Some(e.to_string());
            }
        }
        Ok(decision)
    }
    pub fn apply_execution(&mut self, decision: &ExecutionDecision) -> Result<()> {
        if decision.fault.is_some() {
            self.alarm = true;
            return Ok(());
        }
        let input = &decision.input;
        let order = self
            .orders
            .get_mut(&input.id)
            .ok_or(Error::Invalid("unknown execution order"))?;
        let change = self
            .executions
            .observe_change(
                order.intent.instrument(),
                ExecutionKey::new(order.intent.id(), input.trade_id.as_bytes())?,
                input.terms(order.intent.side())?,
                input.state()?,
                input.source()?,
            )
            .map_err(legacy_execution_error)?;
        require(
            effect_name(change.effect()) == decision.outcome
                && change.reversed() == decision.void_order,
            "execution outcome drift",
        )?;
        order.executed = decision.counters;
        order.receipt_source = Some(decision.receipt);
        if decision.receipt {
            let transaction = input
                .trade_id
                .strip_prefix(self.identity.receipt_prefix())
                .ok_or(Error::Invalid("receipt execution identity"))?;
            let transaction: [u8; 32] = hex::decode(transaction)
                .map_err(|_| Error::Invalid("receipt transaction"))?
                .try_into()
                .map_err(|_| Error::Invalid("receipt transaction"))?;
            order
                .discovery
                .receipts
                .insert(transaction, input.quantity_micros);
            let discovered = order
                .discovery
                .trades
                .values()
                .filter(|t| t.transaction == Some(transaction))
                .try_fold(0i64, |sum, t| {
                    sum.checked_add(t.quantity_micros)
                        .ok_or(Error::Invalid("receipt discovery overflow"))
                })?;
            if discovered > input.quantity_micros
                || order.discovery.trades.values().any(|t| {
                    t.transaction == Some(transaction) && t.stage == pm_venue::TradeStage::Failed
                })
            {
                self.alarm = true;
            }
        }
        order.reconcile_needed = decision.reconcile_needed;
        if decision.void_order {
            order.transition(pm_oms::OrderEvent::ExecutionReversed)?;
        }
        self.alarm |= decision.alarm;
        Ok(())
    }
}
