//! Verified immutable receipt identities; the ordinary ledger handles every retry.
//! One terminal overlay and anchor exist only inside the serial owner transaction.
use super::*;
use crate::{balances::Anchor, executions::RawExecution};
use pm_ledger::{Execution, ExecutionKey, Settlement};
use pm_types::{InstrumentId, IntentId, Micros, Qty, Side};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Capsule {
    id: u64,
    trade: String,
    identity: crate::identity::Identity,
    token: [u8; 32],
    buy: bool,
    cash: i64,
    shares: i64,
    cash_fee: i64,
    share_fee: i64,
    height: u64,
    block: [u8; 32],
}
fn key_hash(key: ExecutionKey) -> Result<[u8; 32]> {
    Ok(pm_codec::sha256(&serde_json::to_vec(&(
        "authenticated-execution-key-v1",
        key.order().get(),
        key.trade_id()?,
    ))?))
}
fn input_key(raw: &RawExecution) -> Result<ExecutionKey> {
    let input = raw.input()?;
    Ok(ExecutionKey::new(
        IntentId::new(input.id)?,
        input.trade_id.as_bytes(),
    )?)
}
impl Capsule {
    fn key(&self) -> Result<ExecutionKey> {
        Ok(ExecutionKey::new(
            IntentId::new(self.id)?,
            self.trade.as_bytes(),
        )?)
    }
    pub(super) fn instrument(&self) -> Result<InstrumentId> {
        Ok(InstrumentId::new(self.token)?)
    }
    pub(super) fn anchor(&self) -> Anchor {
        Anchor {
            height: self.height,
            hash: self.block,
        }
    }
    pub(super) fn terms(&self) -> Result<Execution> {
        Ok(Execution::new(
            if self.buy { Side::Buy } else { Side::Sell },
            Micros::new(self.cash),
            Qty::new(self.shares)?,
            Micros::new(self.cash_fee),
            Micros::new(self.share_fee),
        )?)
    }
    fn capture(account: &Account, key: ExecutionKey) -> Result<Self> {
        let row = account
            .execution
            .book()
            .trade(&key)
            .ok_or(Error::Invalid("unknown historical execution"))?;
        require(
            row.trade().state() == Some(Settlement::Final),
            "historical execution is not final",
        )?;
        let anchor = account
            .receipt_anchors
            .get(&key)
            .ok_or(Error::Invalid("historical execution lacks receipt anchor"))?;
        let terms = row.trade().execution();
        let capsule = Self {
            id: key.order().get(),
            trade: String::from_utf8(key.trade_id()?.to_vec())
                .map_err(|_| Error::Invalid("historical execution key"))?,
            identity: account.identity,
            token: row.instrument().bytes(),
            buy: terms.side() == Side::Buy,
            cash: terms.gross_cash()?.micros(),
            shares: terms.gross_shares()?.micros(),
            cash_fee: terms.cash_fee().micros(),
            share_fee: terms.share_fee().micros(),
            height: anchor.height,
            block: anchor.hash,
        };
        capsule.validate(account, key)?;
        Ok(capsule)
    }
    fn validate(&self, account: &Account, key: ExecutionKey) -> Result<()> {
        require(
            self.key()? == key && self.identity == account.identity,
            "historical execution identity",
        )?;
        account.instrument(self.instrument()?)?;
        let tx = self
            .trade
            .strip_prefix(account.identity.receipt_prefix())
            .ok_or(Error::Invalid("historical execution source"))?;
        let tx: [u8; 32] = hex::decode(tx)
            .map_err(|_| Error::Invalid("historical receipt transaction"))?
            .try_into()
            .map_err(|_| Error::Invalid("historical receipt transaction"))?;
        require(
            tx != [0; 32] && self.block != [0; 32],
            "historical receipt anchor",
        )?;
        self.terms()?;
        Ok(())
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }
    pub(super) fn digest(&self) -> Result<[u8; 32]> {
        Ok(pm_codec::sha256(&self.bytes()?))
    }
}
impl Cache {
    pub fn retire_execution_event(&self, account: &Account, key: ExecutionKey) -> Result<Event> {
        let capsule = Capsule::capture(account, key)?;
        Ok(Event::RetireExecution {
            id: capsule.id,
            trade: capsule.trade.clone(),
            digest: capsule.digest()?,
        })
    }
    pub(super) fn preview_execution(
        &mut self,
        account: &mut Account,
        id: u64,
        trade: &str,
        digest: [u8; 32],
    ) -> Result<Capsule> {
        state(account)?;
        let key = ExecutionKey::new(IntentId::new(id)?, trade.as_bytes())?;
        let capsule = Capsule::capture(account, key)?;
        require(
            capsule.digest()? == digest,
            "historical execution capsule differs",
        )?;
        require(
            account
                .execution_retirement_height()?
                .is_some_and(|h| capsule.height <= h),
            "execution retirement crosses qualified balance cut",
        )?;
        require(
            self.store.get(key_hash(key)?)?.is_none(),
            "duplicate historical execution",
        )?;
        let cuts = account.execution_authorization_cuts()?;
        state(account)?.executions.retire(&capsule, &cuts)?;
        account.execution.retire_execution(&key)?;
        account.receipt_anchors.remove(&key);
        Ok(capsule)
    }
    pub(super) fn prepare_execution(
        &mut self,
        capsule: &Capsule,
    ) -> Result<crate::history_store::Prepared> {
        self.store
            .prepare(&[key_hash(capsule.key()?)?], capsule.bytes()?)
    }
    pub fn open_execution(
        &mut self,
        account: &mut Account,
        raw: &RawExecution,
    ) -> Result<Option<Capsule>> {
        self.check()?;
        let key = input_key(raw)?;
        if let Some(attached) = account.execution.book().historical_attached() {
            require(attached == key, "another historical execution is attached")?;
            return Ok(None);
        }
        if account.execution.book().trade(&key).is_some()
            || account
                .history
                .as_ref()
                .is_none_or(|h| h.executions.count == 0)
        {
            return Ok(None);
        }
        let Some(bytes) = self.store.get(key_hash(key)?)? else {
            return Ok(None);
        };
        // Failures after a verified lookup stop this owner. A disk cache cannot
        // inject an unvalidated row or replace a resident receipt anchor.
        self.poisoned = true;
        let capsule: Capsule = serde_json::from_slice(&bytes)?;
        capsule.validate(account, key)?;
        require(
            !account.receipt_anchors.contains_key(&key),
            "historical execution anchor already resident",
        )?;
        account.execution.attach_execution(
            key,
            capsule.instrument()?,
            capsule.terms()?,
            Settlement::Final,
        )?;
        account.receipt_anchors.insert(key, capsule.anchor());
        self.poisoned = false;
        Ok(Some(capsule))
    }
    pub fn close_execution(
        &mut self,
        account: &mut Account,
        capsule: Option<Capsule>,
    ) -> Result<()> {
        let Some(capsule) = capsule else {
            return Ok(());
        };
        self.poisoned = true;
        let key = capsule.key()?;
        require(
            Capsule::capture(account, key)? == capsule,
            "historical terminal execution changed",
        )?;
        account.execution.detach_execution(&key)?;
        account.receipt_anchors.remove(&key);
        self.poisoned = false;
        Ok(())
    }
    pub fn with_execution<T>(
        &mut self,
        account: &mut Account,
        raw: &RawExecution,
        operation: impl FnOnce(&mut Account) -> Result<T>,
    ) -> Result<T> {
        let order = self.open(account, raw.input()?.id)?;
        let result = (|| {
            let execution = self.open_execution(account, raw)?;
            let result = operation(account);
            self.close_execution(account, execution)?;
            result
        })();
        self.close(account, order)?;
        result
    }
}
impl Account {
    pub(crate) fn execution_retirement_height(&self) -> Result<Option<u64>> {
        let mut height = u64::MAX;
        for id in self.instrument_ids() {
            let instrument = self.instrument(id)?;
            let Some(sample) = instrument
                .balances
                .as_ref()
                .and_then(|b| b.state.snapshot().last)
            else {
                return Ok(None);
            };
            height = height.min(sample.height);
        }
        Ok(Some(height))
    }
    pub(crate) fn execution_authorization_cuts(
        &self,
    ) -> Result<Vec<(InstrumentId, pm_venue::BalanceBlock)>> {
        let mut cuts = Vec::new();
        for id in self.instrument_ids() {
            if let Some(tracking) = &self.instrument(id)?.authorizations {
                cuts.extend(tracking.retained_blocks().map(|block| (id, block)));
            }
        }
        require(cuts.len() <= 768, "retained authorization context bound")?;
        Ok(cuts)
    }
}
