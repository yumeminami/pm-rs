//! Exact public order context; only a journal-derived cache authenticates bytes.
//! No key, signature body, reservation token or send capability is serialized.
use crate::{
    discovery::DiscoveryState,
    model::{Account, ExecutionStats, Input, Order, OrderData},
    require, Error, Result,
};
use pm_oms::OrderState;
use pm_risk::{OrderLimit, OrderRisk, OrderRiskCheckpoint};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub input: Input,
    pub hash: [u8; 32],
    unsigned: bool,
    identity: crate::identity::Identity,
    owner: String,
    prepared: Option<pm_venue::RequestBinding>,
    cancel: Option<pm_venue::RequestBinding>,
    version: u8,
    receipt_source: Option<bool>,
    state: Terminal,
    revision: u64,
    ceiling: Option<i64>,
    cash_fee: i64,
    share_fee: i64,
    totals: ExecutionStats,
    matched: i64,
    reconcile: bool,
    started: bool,
    cursor: Option<String>,
    error: Option<String>,
    trades: BTreeMap<String, pm_venue::DiscoveredTrade>,
    receipts: Vec<([u8; 32], i64)>,
    quantity: i64,
    pub strategy: Option<serde_json::Value>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Terminal {
    Matched,
    Canceled,
    Released,
    Rejected,
}
impl Terminal {
    fn capture(state: OrderState) -> Result<Self> {
        Ok(match state {
            OrderState::Matched => Self::Matched,
            OrderState::Canceled => Self::Canceled,
            OrderState::Released => Self::Released,
            OrderState::Rejected => Self::Rejected,
            _ => return Err(Error::Invalid("history requires terminal order")),
        })
    }
    fn state(self) -> OrderState {
        match self {
            Self::Matched => OrderState::Matched,
            Self::Canceled => OrderState::Canceled,
            Self::Released => OrderState::Released,
            Self::Rejected => OrderState::Rejected,
        }
    }
}
impl Entry {
    pub fn capture(order: &Order, strategy: Option<serde_json::Value>) -> Result<Self> {
        require(
            order.reservation.is_none(),
            "history contains linear reservation",
        )?;
        let saved = order.core().risk().checkpoint();
        require(saved.closed, "history risk still open")?;
        let (ceiling, cash_fee, share_fee) = match saved.limit {
            OrderLimit::Intent {
                cash_fee,
                share_fee,
            } => (None, cash_fee, share_fee),
            OrderLimit::CashCeiling(n) => (Some(n), 0, 0),
        };
        Ok(Self {
            input: order.input.clone(),
            hash: order.hash,
            unsigned: order.unsigned,
            identity: order.identity,
            owner: order.owner_ref.clone(),
            prepared: order.prepared_request.clone(),
            cancel: order.cancel_request.clone(),
            version: order.version,
            receipt_source: order.receipt_source,
            state: Terminal::capture(order.state())?,
            revision: saved.execution_revision,
            ceiling,
            cash_fee,
            share_fee,
            totals: saved.totals.into(),
            matched: saved.matched,
            reconcile: saved.reconcile,
            started: order.discovery.started,
            cursor: order.discovery.cursor.clone(),
            error: order.discovery.error.clone(),
            trades: order.discovery.trades.clone(),
            receipts: order
                .discovery
                .receipts
                .iter()
                .map(|(tx, n)| (*tx, *n))
                .collect(),
            quantity: order.discovery.quantity,
            strategy,
        })
    }
    pub fn bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }
    pub fn digest(&self) -> Result<[u8; 32]> {
        Ok(pm_codec::sha256(&self.bytes()?))
    }
    pub fn restore(&self, account: &Account) -> Result<Order> {
        let intent = self.input.intent()?;
        let binding = account
            .opening
            .clob
            .as_ref()
            .ok_or(Error::Invalid("history account binding"))?;
        require(
            self.identity == account.identity
                && self.version == account.opening.version
                && self.owner == hex::encode(binding.owner_sha256),
            "history account identity",
        )?;
        account.instrument(intent.instrument())?;
        if !self.unsigned {
            require(
                self.hash
                    == pm_sign::order_digest(
                        &self.identity.domain(),
                        &crate::wire::order(&self.input, &self.identity)?,
                    )?
                    && self.prepared.is_some(),
                "history signed identity",
            )?;
        }
        require(
            self.trades.len() <= 4096 && self.receipts.len() <= 4096,
            "history discovery bound",
        )?;
        let mut quantity = 0i64;
        for (id, trade) in &self.trades {
            trade.validate()?;
            require(id == &trade.trade_id, "history trade identity")?;
            quantity = quantity
                .checked_add(trade.quantity_micros)
                .ok_or(Error::Invalid("history quantity"))?;
        }
        require(quantity == self.quantity, "history discovery quantity")?;
        let mut receipts = BTreeMap::new();
        for (tx, n) in &self.receipts {
            require(
                *tx != [0; 32] && *n > 0 && receipts.insert(*tx, *n).is_none(),
                "history receipt identity",
            )?;
        }
        let t = self.totals;
        let risk = OrderRisk::from_checkpoint(OrderRiskCheckpoint {
            execution_revision: self.revision,
            intent,
            limit: self.ceiling.map_or(
                OrderLimit::Intent {
                    cash_fee: self.cash_fee,
                    share_fee: self.share_fee,
                },
                OrderLimit::CashCeiling,
            ),
            totals: pm_risk::ExecutionTotals {
                gross: t.gross,
                net: t.net,
                cash_fees: t.cash_fees,
                share_fees: t.share_fees,
                reversed: t.reversed,
                gross_cash: t.gross_cash,
            },
            matched: self.matched,
            closed: true,
            reconcile: self.reconcile,
        })?;
        Order::from_terminal_checkpoint(
            pm_oms::Order::from_terminal_checkpoint(self.state.state(), risk)?,
            OrderData {
                verify_match: false,
                last_match_seq: None,
                unsigned: self.unsigned,
                owner_ref: self.owner.clone(),
                prepared_request: self.prepared.clone(),
                cancel_request: self.cancel.clone(),
                identity: self.identity,
                input: self.input.clone(),
                intent,
                hash: self.hash,
                reservation: None,
                version: self.version,
                receipt_source: self.receipt_source,
                discovery: DiscoveryState {
                    started: self.started,
                    cursor: self.cursor.clone(),
                    error: self.error.clone(),
                    trades: self.trades.clone(),
                    receipts,
                    quantity,
                },
            },
        )
    }
}
