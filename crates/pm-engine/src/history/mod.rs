//! Journal-derived authenticated order history. See AUTHENTICATED_HISTORY.md.
//! Cache bytes never grant POST authority; every financial mutation uses the
//! original managed order and the same execution account before detaching it.
mod decoded;
mod entry;
mod execution_totals;
mod executions;
mod markets;
mod pages;
mod state;
use crate::{history_store::Store, model::Account, require, Error, Result};
use entry::Entry;
use serde::{Deserialize, Serialize};
pub(crate) use state::{Scope, State};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub history_version: u8,
    pub event: Event,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "history", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Event {
    Enable,
    EnableMarkets,
    RetireMarkets {
        markets: Vec<u64>,
        digest: [u8; 32],
    },
    Retire {
        id: u64,
        digest: [u8; 32],
    },
    RetireExecution {
        id: u64,
        trade: String,
        digest: [u8; 32],
    },
    Begin {
        token: [u8; 32],
    },
    Page {
        generation: u64,
        page: Box<pm_venue::AssetPage>,
    },
    Fault {
        token: [u8; 32],
        generation: u64,
        message: String,
    },
}
impl Event {
    pub fn version(&self) -> u8 {
        if matches!(self, Self::EnableMarkets | Self::RetireMarkets { .. }) {
            3
        } else if matches!(self, Self::RetireExecution { .. }) {
            2
        } else {
            1
        }
    }
}
pub(crate) struct Cache {
    store: Store,
    decoded: decoded::Decoded,
    poisoned: bool,
}
pub(crate) struct Lease {
    entry: Entry,
    hash: [u8; 32],
    inventory: Option<(pm_types::InstrumentId, i64)>,
}
struct Update {
    old: Option<[u8; 32]>,
    entry: Entry,
}
pub(crate) struct Plan {
    account: Account,
    updates: Vec<Update>,
    execution: Option<executions::Capsule>,
    markets: Option<markets::Capsule>,
}
fn key_id(id: u64) -> [u8; 32] {
    pm_codec::sha256(&[b"authenticated-order-id-v1".as_slice(), &id.to_le_bytes()].concat())
}
fn key_hash(hash: [u8; 32]) -> [u8; 32] {
    pm_codec::sha256(&[b"authenticated-order-hash-v1".as_slice(), &hash].concat())
}
fn state(account: &mut Account) -> Result<&mut State> {
    account
        .history
        .as_mut()
        .ok_or(Error::Invalid("history not enabled"))
}
fn metadata(account: &Account, id: u64) -> Result<Option<serde_json::Value>> {
    account
        .automation
        .as_ref()
        .map(|s| s.history_metadata(id))
        .transpose()
        .map(Option::flatten)
}
impl Cache {
    pub(crate) fn checkpoint_capsules(
        &self,
        limit: usize,
    ) -> Result<Vec<crate::history_store::CheckpointCapsule>> {
        self.check()?;
        self.store.checkpoint_capsules(limit)
    }
    pub(crate) fn install_capsules(
        &mut self,
        capsules: Vec<crate::history_store::CheckpointCapsule>,
    ) -> Result<()> {
        self.store.install_capsules(capsules)
    }
    pub fn new(path: &Path) -> Self {
        Self {
            store: Store::authenticated(path),
            decoded: decoded::Decoded::default(),
            poisoned: false,
        }
    }
    pub fn check(&self) -> Result<()> {
        require(!self.poisoned, "authenticated history cache poisoned")?;
        self.store.check()
    }
    fn get(&mut self, key: [u8; 32]) -> Result<Option<Lease>> {
        self.check()?;
        let Some(bytes) = self.store.get(key)? else {
            return Ok(None);
        };
        let (entry, hash) = match self.decoded.get(bytes) {
            Ok(value) => value,
            Err(error) => {
                self.poisoned = true;
                return Err(error);
            }
        };
        Ok(Some(Lease {
            entry,
            hash,
            inventory: None,
        }))
    }
    pub fn open(&mut self, account: &mut Account, id: u64) -> Result<Option<Lease>> {
        self.check()?;
        if account.execution.orders().contains_key(&id) {
            return Ok(None);
        }
        require(account.history.is_some(), "unknown intent")?;
        let mut lease = self
            .get(key_id(id))?
            .ok_or(Error::Invalid("unknown historical intent"))?;
        require(lease.entry.input.id == id, "historical key identity")?;
        self.store
            .check_append_capacity(&[key_id(id), key_hash(lease.entry.hash)], 1)?;
        lease.inventory = self.open_inventory(account, lease.entry.input.intent()?.instrument())?;
        self.poisoned = true;
        account
            .execution
            .attach_historical(lease.entry.restore(account)?)?;
        self.poisoned = false;
        Ok(Some(lease))
    }
    pub fn close(&mut self, account: &mut Account, lease: Option<Lease>) -> Result<()> {
        let Some(lease) = lease else {
            return Ok(());
        };
        // Any failure after attachment prevents this owner from doing more work.
        self.poisoned = true;
        let order = account.execution.detach_historical(lease.entry.input.id)?;
        if lease.inventory.is_none() {
            if let Some(s) = &mut account.automation {
                s.remember_budget_take(&order, lease.entry.strategy.as_ref())?;
            }
        }
        let entry = Entry::capture(&order, lease.entry.strategy.clone())?;
        if entry != lease.entry {
            let bytes = entry.bytes()?;
            let digest = pm_codec::sha256(&bytes);
            let mut next = state(account)?.clone();
            next.revise(&order, digest, false)?;
            self.publish_bytes(
                Update {
                    old: Some(lease.hash),
                    entry,
                },
                bytes,
            )?;
            *state(account)? = next;
        }
        self.close_inventory(account, lease.inventory)?;
        self.poisoned = false;
        Ok(())
    }
    pub fn with_order<T>(
        &mut self,
        account: &mut Account,
        id: u64,
        operation: impl FnOnce(&mut Account) -> Result<T>,
    ) -> Result<T> {
        let lease = self.open(account, id)?;
        let result = operation(account);
        self.close(account, lease)?;
        result
    }
    pub fn retire_event(&self, account: &Account, id: u64) -> Result<Event> {
        let order = account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("unknown archive order"))?;
        Ok(Event::Retire {
            id,
            digest: Entry::capture(order, metadata(account, id)?)?.digest()?,
        })
    }
    fn publish(&mut self, update: Update) -> Result<()> {
        let bytes = update.entry.bytes()?;
        self.publish_bytes(update, bytes)
    }
    fn publish_bytes(&mut self, update: Update, bytes: Vec<u8>) -> Result<()> {
        let keys = [key_id(update.entry.input.id), key_hash(update.entry.hash)];
        let prepared = match update.old {
            Some(old) => self.store.replace(&keys, old, bytes)?,
            None => self.store.prepare(&keys, bytes)?,
        };
        let (bytes, hash) = prepared.value();
        self.store.publish(prepared)?;
        self.decoded.remember(bytes, update.entry, hash);
        Ok(())
    }
    pub fn plan(&mut self, account: &Account, record: &Record) -> Result<Plan> {
        self.check()?;
        require(
            record.history_version == record.event.version(),
            "history record version",
        )?;
        let mut next = account.automation_snapshot()?;
        let (updates, execution, markets) = self.preview(&mut next, &record.event)?;
        let keys: Vec<_> = updates
            .iter()
            .flat_map(|u| [key_id(u.entry.input.id), key_hash(u.entry.hash)])
            .collect();
        self.store.check_append_capacity(
            &keys,
            u64::try_from(updates.len()).map_err(|_| Error::Invalid("history updates"))?,
        )?;
        for update in &updates {
            let keys = [key_id(update.entry.input.id), key_hash(update.entry.hash)];
            // Discarded preparations validate every value and previous index
            // before the authoritative event can commit. Publication prepares
            // again at successive revisions; only the owner can advance them.
            match update.old {
                Some(old) => {
                    self.store.replace(&keys, old, update.entry.bytes()?)?;
                }
                None => {
                    self.store.prepare(&keys, update.entry.bytes()?)?;
                }
            }
        }
        if let Some(capsule) = &execution {
            self.prepare_execution(capsule)?;
        }
        if let Some(capsule) = &markets {
            self.prepare_markets(capsule)?;
        }
        Ok(Plan {
            account: next,
            updates,
            execution,
            markets,
        })
    }
    pub fn commit(&mut self, account: &mut Account, plan: Plan) -> Result<()> {
        self.check()?;
        self.poisoned = true;
        for update in plan.updates {
            self.publish(update)?;
        }
        if let Some(capsule) = plan.execution {
            let prepared = self.prepare_execution(&capsule)?;
            self.store.publish(prepared)?;
        }
        if let Some(capsule) = plan.markets {
            let prepared = self.prepare_markets(&capsule)?;
            self.store.publish(prepared)?;
        }
        *account = plan.account;
        self.poisoned = false;
        Ok(())
    }
    pub fn replay(&mut self, account: &mut Account, record: &Record) -> Result<()> {
        let plan = self.plan(account, record)?;
        self.commit(account, plan)
    }
    fn preview(
        &mut self,
        account: &mut Account,
        event: &Event,
    ) -> Result<(
        Vec<Update>,
        Option<executions::Capsule>,
        Option<markets::Capsule>,
    )> {
        match event {
            Event::EnableMarkets => {
                require(
                    !state(account)?.markets.enabled,
                    "market history already enabled",
                )?;
                state(account)?.markets.enabled = true;
            }
            Event::RetireMarkets { markets, digest } => {
                return Ok((
                    Vec::new(),
                    None,
                    Some(self.preview_markets(account, markets, *digest)?),
                ));
            }
            Event::Enable => {
                require(
                    account.history.is_none()
                        && account.automation.is_some()
                        && account
                            .execution
                            .orders()
                            .values()
                            .all(|o| o.receipt_source != Some(false)),
                    "history enrollment",
                )?;
                let mut next = State::default();
                for id in account.instrument_ids() {
                    next.scopes.insert(id, Scope::default());
                }
                for order in account.execution.orders_mut() {
                    if !order.unsigned {
                        let token = order.intent.instrument();
                        next.signed(token, next.next_generation(token)?);
                    }
                    // A new full asset scan takes over unfinished pagination.
                    // Known trades/receipts are retained; all scopes begin held.
                    order.discovery.cursor = None;
                }
                account.history = Some(next);
            }
            Event::Retire { id, digest } => {
                state(account)?;
                let order = account
                    .execution
                    .orders()
                    .get(id)
                    .ok_or(Error::Invalid("unknown archive order"))?;
                let entry = Entry::capture(order, metadata(account, *id)?)?;
                require(entry.digest()? == *digest, "archive context differs")?;
                entry.restore(account)?;
                require(
                    self.get(key_id(*id))?.is_none() && self.get(key_hash(entry.hash))?.is_none(),
                    "duplicate historical identity",
                )?;
                let order = account.execution.archive_terminal(*id)?;
                state(account)?.revise(&order, *digest, true)?;
                if let Some(s) = &mut account.automation {
                    s.remember_budget_take(&order, entry.strategy.as_ref())?;
                    s.retire_metadata(*id);
                }
                return Ok((vec![Update { old: None, entry }], None, None));
            }
            Event::RetireExecution { id, trade, digest } => {
                return Ok((
                    Vec::new(),
                    Some(self.preview_execution(account, *id, trade, *digest)?),
                    None,
                ));
            }
            Event::Begin { token } => {
                let token = pm_types::InstrumentId::new(*token)?;
                account.instrument(token)?;
                let scope = state(account)?.scopes.entry(token).or_default();
                scope.cursor = Some("MA==".into());
                scope.scan_generation = scope.generation;
                scope.error = None;
                scope.scan_started_at = None;
            }
            Event::Fault {
                token,
                generation,
                message,
            } => {
                let token = pm_types::InstrumentId::new(*token)?;
                let scope = state(account)?
                    .scopes
                    .get_mut(&token)
                    .ok_or(Error::Invalid("unknown history scan"))?;
                require(
                    *generation == scope.scan_generation
                        && !message.is_empty()
                        && message.len() <= 128,
                    "historical scan fault binding",
                )?;
                scope.error = Some(message.clone());
            }
            Event::Page { generation, page } => {
                return Ok((self.preview_page(account, *generation, page)?, None, None))
            }
        }
        Ok((Vec::new(), None, None))
    }
}
