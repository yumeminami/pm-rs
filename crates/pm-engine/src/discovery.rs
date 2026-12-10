//! Durable transaction discovery. REST locates transactions; receipts book money.
//! Kind 6 records contain only the credential-free validated projection. A scan
//! is not a snapshot and never proves absence. See ENGINE_SLICE.
use crate::{model::Account, require, Error, Result};
use pm_venue::{DiscoveredTrade, DiscoveryPage, TradeStage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct DiscoveryState {
    pub started: bool,
    pub cursor: Option<String>,
    pub error: Option<String>,
    pub trades: BTreeMap<String, DiscoveredTrade>,
    pub receipts: BTreeMap<[u8; 32], i64>,
    pub quantity: i64,
}
impl DiscoveryState {
    pub fn pending(&self) -> bool {
        if self.cursor.is_some()
            || self.trades.values().any(|t| {
                t.stage == TradeStage::Failed
                    || t.transaction
                        .is_none_or(|tx| !self.receipts.contains_key(&tx))
            })
        {
            return true;
        }
        let mut totals: BTreeMap<[u8; 32], i64> = BTreeMap::new();
        for trade in self.trades.values() {
            if let Some(tx) = trade.transaction {
                let total = totals.entry(tx).or_default();
                let Some(sum) = total.checked_add(trade.quantity_micros) else {
                    return true;
                };
                *total = sum;
            }
        }
        totals
            .iter()
            .any(|(tx, quantity)| self.receipts.get(tx).is_none_or(|booked| booked < quantity))
    }
    pub fn transactions(&self) -> BTreeSet<[u8; 32]> {
        self.trades
            .values()
            .filter(|t| t.stage != TradeStage::Failed)
            .filter_map(|t| t.transaction)
            .filter(|tx| !self.receipts.contains_key(tx))
            .collect()
    }
    pub(crate) fn merge(&mut self, page: &DiscoveryPage) -> Result<()> {
        let mut trades = self.trades.clone();
        for next in &page.trades {
            let mut normalized = next.clone();
            if let Some(old) = trades.get(&next.trade_id) {
                require(
                    old.quantity_micros == next.quantity_micros
                        && old.price_pips == next.price_pips
                        && old.match_time == next.match_time,
                    "discovered trade changed economics",
                )?;
                let receipt = old
                    .transaction
                    .is_some_and(|tx| self.receipts.contains_key(&tx));
                if old.stage != TradeStage::Pending || receipt {
                    // Ignore stale non-final status; a contrary direct terminal
                    // report or a changed terminal transaction is a hard fault.
                    require(
                        next.stage == TradeStage::Pending
                            || next.stage == old.stage
                            || (receipt
                                && old.stage == TradeStage::Pending
                                && next.stage == TradeStage::Confirmed),
                        "conflicting discovery finality",
                    )?;
                    if next.stage == TradeStage::Pending {
                        continue;
                    }
                    require(
                        old.transaction
                            .zip(next.transaction)
                            .is_none_or(|(a, b)| a == b),
                        "confirmed transaction changed",
                    )?;
                    // transaction_hash is optional even on terminal REST rows.
                    // A later reading may enrich it; omission cannot erase it.
                    normalized.transaction = next.transaction.or(old.transaction);
                }
            }
            trades.insert(next.trade_id.clone(), normalized);
        }
        require(trades.len() <= 4096, "discovery capacity")?;
        let quantity = trades.values().try_fold(0i64, |sum, t| {
            sum.checked_add(t.quantity_micros)
                .ok_or(Error::Invalid("discovery quantity overflow"))
        })?;
        let mut totals: BTreeMap<[u8; 32], i64> = BTreeMap::new();
        for trade in trades.values() {
            if let Some(tx) = trade.transaction {
                let total = totals.entry(tx).or_default();
                *total = total
                    .checked_add(trade.quantity_micros)
                    .ok_or(Error::Invalid("transaction quantity overflow"))?;
            }
        }
        for (tx, total) in totals {
            require(
                self.receipts.get(&tx).is_none_or(|shares| *shares >= total),
                "receipt smaller than discovered fills",
            )?;
        }
        self.trades = trades;
        self.quantity = quantity;
        self.cursor = page.next_cursor.clone();
        self.error = None;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "discovery", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiscoveryRecord {
    Start { id: u64 },
    Page { id: u64, page: Box<DiscoveryPage> },
    Fault { id: u64, message: String },
}
impl DiscoveryRecord {
    pub fn id(&self) -> u64 {
        match self {
            Self::Start { id } | Self::Page { id, .. } | Self::Fault { id, .. } => *id,
        }
    }
}
impl Account {
    /// Scope checks do not mutate discovery or inspect another order's state.
    /// Merge conflicts are durable alarms, so they are handled during apply.
    pub(crate) fn validate_discovery(&self, record: &DiscoveryRecord) -> Result<()> {
        require(
            self.opening.version >= 2,
            "discovery requires execution accounting",
        )?;
        let order = self
            .execution
            .orders()
            .get(&record.id())
            .ok_or(Error::Invalid("unknown discovery order"))?;
        require(!order.unsigned, "unsigned order has no exchange evidence")?;
        require(
            order.receipt_source != Some(false),
            "cannot mix discovery and normalized executions",
        )?;
        match record {
            DiscoveryRecord::Start { .. } => {}
            DiscoveryRecord::Page { page, .. } => {
                page.validate()?;
                if let Some(binding) = &self.opening.clob {
                    require(
                        page.provider == binding.provider()?
                            && page.owner_sha256 == binding.owner_sha256,
                        "discovery credential binding",
                    )?;
                }
                require(
                    order.discovery.started
                        && page.order_hash == order.hash
                        && page.wallet == self.identity.maker
                        && page.instrument == order.intent.instrument().bytes()
                        && page.buy == (order.intent.side() == pm_types::Side::Buy)
                        && order.discovery.cursor.as_ref() == Some(&page.cursor),
                    "discovery page scope",
                )?;
            }
            DiscoveryRecord::Fault { message, .. } => {
                require(
                    order.discovery.started && !message.is_empty() && message.len() <= 256,
                    "discovery fault",
                )?;
            }
        }
        Ok(())
    }
    pub fn apply_discovery(&mut self, record: &DiscoveryRecord) -> Result<()> {
        self.validate_discovery(record)?;
        let order = self
            .execution
            .order_mut(&record.id())
            .ok_or(Error::Invalid("unknown discovery order"))?;
        match record {
            DiscoveryRecord::Start { .. } => {
                order.receipt_source = Some(true);
                order.discovery.started = true;
                // Resume an unfinished bounded scan. Once the end cursor was
                // observed, the next round starts at the head to catch updates.
                order.discovery.cursor.get_or_insert_with(|| "MA==".into());
            }
            DiscoveryRecord::Page { page, .. } => {
                if let Err(error) = order.discovery.merge(page) {
                    self.alarm = true;
                    order.discovery.error = Some(error.to_string());
                }
            }
            DiscoveryRecord::Fault { message, .. } => {
                order.discovery.error = Some(message.clone());
            }
        }
        Ok(())
    }
}
