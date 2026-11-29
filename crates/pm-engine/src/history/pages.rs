//! Resolve only hashes returned by an asset scan; empty pages do no cold I/O.
//! Planning changes a data-only account, then the journal commits before publish.
use super::*;
use crate::model::Order;
use pm_venue::{AssetPage, TradeAllocation};
use std::collections::{btree_map::Entry as Slot, BTreeMap};

#[derive(Clone, Copy)]
struct AllocationOwner {
    id: Option<u64>,
    owner: [u8; 32],
    wallet: [u8; 20],
    instrument: [u8; 32],
    buy: bool,
}
impl AllocationOwner {
    fn checked(order: &Order, a: &TradeAllocation, page: &AssetPage) -> Result<Self> {
        Ok(Self {
            id: validate(order, a, page)?.then_some(order.input.id),
            owner: a.owner_sha256,
            wallet: a.wallet,
            instrument: a.instrument,
            buy: a.buy,
        })
    }
    fn check(&self, a: &TradeAllocation) -> Result<Option<u64>> {
        require(
            self.owner == a.owner_sha256
                && self.wallet == a.wallet
                && self.instrument == a.instrument
                && self.buy == a.buy,
            "historical trade allocation identity",
        )?;
        Ok(self.id)
    }
}

fn validate(order: &Order, a: &TradeAllocation, page: &AssetPage) -> Result<bool> {
    require(
        !order.unsigned
            && order.hash == a.order_hash
            && order.owner_ref == hex::encode(a.owner_sha256)
            && a.owner_sha256 == page.owner_sha256
            && a.wallet == order.identity.maker
            && a.instrument == order.intent.instrument().bytes()
            && a.buy == (order.intent.side() == pm_types::Side::Buy),
        "historical trade allocation identity",
    )?;
    require(
        order.receipt_source != Some(false),
        "history cannot mix execution sources",
    )?;
    Ok(a.instrument == page.instrument)
}
fn merge(
    account: &mut Account,
    id: u64,
    page: &AssetPage,
    trades: Vec<pm_venue::DiscoveredTrade>,
) -> Result<()> {
    let order = account
        .execution
        .order_mut(&id)
        .ok_or(Error::Invalid("historical page order"))?;
    let projected = page.order_page(
        order.hash,
        order.intent.side() == pm_types::Side::Buy,
        trades,
    );
    order.receipt_source = Some(true);
    order.discovery.started = true;
    if let Err(error) = order.discovery.merge(&projected) {
        account.alarm = true;
        order.discovery.error = Some(error.to_string());
    }
    Ok(())
}
impl Cache {
    fn allocation_owner(
        &mut self,
        account: &mut Account,
        a: &TradeAllocation,
        page: &AssetPage,
    ) -> Result<Option<AllocationOwner>> {
        if let Some(order) = account
            .execution
            .orders()
            .values()
            .find(|o| o.hash == a.order_hash)
        {
            return Ok(Some(AllocationOwner::checked(order, a, page)?));
        }
        let Some(lease) = self.get(key_hash(a.order_hash))? else {
            return Ok(None);
        };
        require(
            lease.entry.hash == a.order_hash,
            "history hash index identity",
        )?;
        let inventory = self.open_inventory(account, lease.entry.input.intent()?.instrument())?;
        let result = lease
            .entry
            .restore(account)
            .and_then(|o| AllocationOwner::checked(&o, a, page));
        self.close_inventory(account, inventory)?;
        Ok(Some(result?))
    }
    pub(super) fn preview_page(
        &mut self,
        account: &mut Account,
        generation: u64,
        page: &AssetPage,
    ) -> Result<Vec<Update>> {
        page.validate()?;
        let token = pm_types::InstrumentId::new(page.instrument)?;
        let binding = account
            .opening
            .clob
            .as_ref()
            .ok_or(Error::Invalid("history page account"))?;
        require(
            page.provider == binding.provider()?
                && page.owner_sha256 == binding.owner_sha256
                && page.wallet == account.identity.maker,
            "history page credential scope",
        )?;
        let track_time = state(account)?.markets.enabled;
        let scope = state(account)?
            .scopes
            .get(&token)
            .ok_or(Error::Invalid("history page before scan"))?;
        require(
            scope.scan_generation == generation && scope.cursor.as_ref() == Some(&page.cursor),
            "history page cursor/generation",
        )?;
        let mut groups: BTreeMap<u64, Vec<_>> = BTreeMap::new();
        // This loop changes neither the account nor the verified history index.
        // Keep only fixed-size identity checks, never one full cold order per fill.
        let mut owners = BTreeMap::new();
        for a in &page.allocations {
            let owner = match owners.entry(a.order_hash) {
                Slot::Occupied(slot) => *slot.get(),
                Slot::Vacant(slot) => *slot.insert(self.allocation_owner(account, a, page)?),
            };
            let Some(owner) = owner else { continue };
            if let Some(id) = owner.check(a)? {
                groups.entry(id).or_default().push(a.trade.clone());
            }
        }
        let mut updates = Vec::new();
        let mut bytes = 0usize;
        for (id, trades) in groups {
            if account.execution.orders().contains_key(&id) {
                merge(account, id, page, trades)?;
                continue;
            }
            let lease = self
                .get(key_id(id))?
                .ok_or(Error::Invalid("missing historical page identity"))?;
            require(lease.entry.input.id == id, "history order index identity")?;
            account
                .execution
                .attach_historical(lease.entry.restore(account)?)?;
            merge(account, id, page, trades)?;
            let order = account.execution.detach_historical(id)?;
            let entry = Entry::capture(&order, lease.entry.strategy)?;
            if entry.digest()? != lease.hash {
                bytes = bytes
                    .checked_add(entry.bytes()?.len())
                    .ok_or(Error::Invalid("history update size"))?;
                require(
                    bytes <= crate::history_store::VALUE_LIMIT,
                    "history update round bound",
                )?;
                state(account)?.revise(&order, entry.digest()?, false)?;
                updates.push(Update {
                    old: Some(lease.hash),
                    entry,
                });
            }
        }
        let scope = state(account)?
            .scopes
            .get_mut(&token)
            .ok_or(Error::Invalid("missing history scan"))?;
        scope.cursor = page.next_cursor.clone();
        scope.error = None;
        if track_time {
            if page.cursor == "MA==" {
                scope.scan_started_at = Some(page.timestamp);
            }
            require(
                scope.scan_started_at.is_some_and(|at| at <= page.timestamp),
                "market history scan time",
            )?;
        }
        if scope.cursor.is_none() {
            scope.completed = Some(generation);
            if track_time {
                scope.completed_at = scope.scan_started_at;
            }
        }
        Ok(updates)
    }
}
