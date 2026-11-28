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
}
impl RawExecution {
    pub fn new(body: Vec<u8>) -> Result<Self> {
        let result = Self {
            sha256: pm_codec::sha256(&body),
            body,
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
    pub fn plan_execution(&self, seq: u64, raw: &RawExecution) -> Result<ExecutionDecision> {
        require(
            self.opening.version == 2,
            "execution evidence requires format 2",
        )?;
        let input = raw.input()?;
        let order = self
            .orders
            .get(&input.id)
            .ok_or(Error::Invalid("unknown execution order"))?;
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
        };
        let prior = self.executions.trade(&key).copied();
        let projection = self.executions.projected(key, terms, reported, source);
        let planned = (|| -> Result<_> {
            let (ledger, effect) = projection.map_err(Error::Settlement)?;
            let first = prior.is_none();
            let target = if source == Evidence::Stream {
                Settlement::Provisional
            } else {
                reported
            };
            let reversed = target == Settlement::Reversed
                && !matches!(
                    prior.and_then(|p| p.state()),
                    Some(Settlement::Reversed | Settlement::Final)
                );
            let mut counters = order.executed;
            if first {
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
                if target != Settlement::Reversed {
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
            let limit = bounded_notional(
                order.intent.price(),
                decision.input.quantity_micros,
                order.intent.side() == Side::Buy,
            )?;
            let worse_price = match order.intent.side() {
                Side::Buy => decision.input.collateral_micros > limit,
                Side::Sell => decision.input.collateral_micros < limit,
            };
            let alarm = counters.gross > order.intent.size().micros()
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
        let effect = self.executions.observe(
            ExecutionKey::new(order.intent.id(), input.trade_id.as_bytes())?,
            input.terms(order.intent.side())?,
            input.state()?,
            input.source()?,
        )?;
        require(
            effect_name(effect) == decision.outcome,
            "execution outcome drift",
        )?;
        order.executed = decision.counters;
        order.reconcile_needed = decision.reconcile_needed;
        if decision.void_order {
            order.transition(pm_oms::OrderEvent::ExecutionReversed)?;
        }
        self.alarm |= decision.alarm;
        Ok(())
    }
}
