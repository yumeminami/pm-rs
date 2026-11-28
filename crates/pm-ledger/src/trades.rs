//! The account owns this bounded, deterministic execution index and ledger.
//! Keep terminal rows: evicting them would let an old replay book money twice.
//! Reject changed terms and capacity exhaustion before touching balances.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
use crate::{Effect, Evidence, Execution, Settlement, SettlementError, SettlementLedger, Trade};
use alloc::collections::BTreeMap;
use pm_types::{IntentId, Micros, TypesError};

/// Exact opaque identity, without truncation or hash-based deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExecutionKey {
    order: IntentId,
    id: [u8; 128],
    length: u8,
}
impl ExecutionKey {
    pub fn new(order: IntentId, id: &[u8]) -> Result<Self, TypesError> {
        if id.is_empty() || id.len() > 128 || !id.iter().all(u8::is_ascii_graphic) {
            return Err(TypesError::Format);
        }
        let length = u8::try_from(id.len()).map_err(|_| TypesError::Overflow)?;
        let mut bytes = [0; 128];
        for (out, byte) in bytes.iter_mut().zip(id) {
            *out = *byte;
        }
        Ok(Self {
            order,
            id: bytes,
            length,
        })
    }
}

/// One account/instrument; memory is bounded by a caller-supplied row capacity.
/// Rebuild from the complete journal on recovery. No final row is discarded.
#[derive(Clone)]
pub struct ExecutionBook {
    ledger: SettlementLedger,
    trades: BTreeMap<ExecutionKey, Trade>,
    capacity: usize,
}
impl ExecutionBook {
    pub fn new(cash: Micros, shares: Micros, capacity: usize) -> Result<Self, TypesError> {
        if capacity == 0 {
            return Err(TypesError::Zero);
        }
        Ok(Self {
            ledger: SettlementLedger::new(cash, shares)?,
            trades: BTreeMap::new(),
            capacity,
        })
    }
    pub fn ledger(&self) -> &SettlementLedger {
        &self.ledger
    }
    pub fn trade(&self, key: &ExecutionKey) -> Option<&Trade> {
        self.trades.get(key)
    }
    /// Read-only provenance checks must visit every finalized row, including
    /// offsetting executions that would disappear in an aggregate comparison.
    pub fn trades(&self) -> impl Iterator<Item = (&ExecutionKey, &Trade)> {
        self.trades.iter()
    }
    pub fn len(&self) -> usize {
        self.trades.len()
    }
    pub fn is_empty(&self) -> bool {
        self.trades.is_empty()
    }

    fn prepare(
        &self,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<(Trade, SettlementLedger, Effect), SettlementError> {
        let mut trade = if let Some(trade) = self.trades.get(&key) {
            if trade.execution() != execution {
                return Err(SettlementError::ChangedExecution);
            }
            *trade
        } else {
            if self.trades.len() >= self.capacity {
                return Err(SettlementError::Capacity);
            }
            Trade::new(execution)
        };
        let mut ledger = self.ledger;
        let effect = trade.observe(&mut ledger, reported, evidence)?;
        Ok((trade, ledger, effect))
    }

    /// Preflight before persisting the decision. The serial owner must journal
    /// the same inputs, fsync, then observe them before processing another fact.
    pub fn preview(
        &self,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<Effect, SettlementError> {
        self.prepare(key, execution, reported, evidence)
            .map(|(_, _, effect)| effect)
    }

    pub fn projected(
        &self,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<(SettlementLedger, Effect), SettlementError> {
        self.prepare(key, execution, reported, evidence)
            .map(|(_, ledger, effect)| (ledger, effect))
    }

    pub fn observe(
        &mut self,
        key: ExecutionKey,
        execution: Execution,
        reported: Settlement,
        evidence: Evidence,
    ) -> Result<Effect, SettlementError> {
        let (trade, ledger, effect) = self.prepare(key, execution, reported, evidence)?;
        self.trades.insert(key, trade);
        self.ledger = ledger;
        Ok(effect)
    }
}
