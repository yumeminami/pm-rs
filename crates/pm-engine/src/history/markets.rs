//! Closed working sets retain cash and cold identity. See AUTHENTICATED_MARKET_RETIREMENT.md.
mod eligibility;
mod leases;
use super::*;
use crate::{automation::cycle::Tracked, instruments::Config, strategy_runtime::config::Market};
use pm_types::InstrumentId;
use std::collections::BTreeSet;

#[derive(Clone, Default, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
pub(crate) struct Totals {
    pub enabled: bool,
    pub groups: u64,
    pub markets: u64,
    pub instruments: u64,
    pub redemptions: u64,
    pub cash_micros: i64,
    pub floor: Option<(u64, [u8; 32])>,
    pub digest: [u8; 32],
}
impl Totals {
    pub fn supports(&self, block: pm_venue::BalanceBlock) -> bool {
        self.floor.is_none_or(|(height, hash)| {
            block.height > height || (block.height == height && block.hash == hash)
        })
    }
    pub fn supports_height(&self, height: u64) -> bool {
        self.floor.is_none_or(|(floor, _)| height >= floor)
    }
    fn retire(&mut self, capsule: &Capsule) -> Result<()> {
        require(
            self.enabled
                && capsule.ordinal
                    == self
                        .groups
                        .checked_add(1)
                        .ok_or(Error::Invalid("market archive ordinal"))?,
            "market archive generation",
        )?;
        self.groups = capsule.ordinal;
        self.markets = self
            .markets
            .checked_add(
                u64::try_from(capsule.markets.len())
                    .map_err(|_| Error::Invalid("market archive count"))?,
            )
            .ok_or(Error::Invalid("market archive count"))?;
        self.instruments = self
            .instruments
            .checked_add(
                u64::try_from(capsule.assets.len())
                    .map_err(|_| Error::Invalid("market archive count"))?,
            )
            .ok_or(Error::Invalid("market archive count"))?;
        for r in &capsule.redemptions {
            if let Some((height, hash)) = self.floor {
                require(
                    r.block_number != height || r.block_hash == hash,
                    "market archive conversion block conflict",
                )?;
            }
            if self.floor.is_none_or(|(height, _)| r.block_number > height) {
                self.floor = Some((r.block_number, r.block_hash));
            }
            self.cash_micros = self
                .cash_micros
                .checked_add(r.cash_micros)
                .ok_or(Error::Invalid("market archive cash"))?;
            self.redemptions = self
                .redemptions
                .checked_add(1)
                .ok_or(Error::Invalid("market archive count"))?;
        }
        self.digest = pm_codec::sha256(&serde_json::to_vec(&(
            "authenticated-markets-v1",
            self.digest,
            capsule.digest()?,
        ))?);
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedMarket {
    config: Market,
    tracked: Tracked,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    config: Config,
    share_fees: i64,
    converted: bool,
    balance_binding: pm_venue::BalanceBinding,
    qualification: serde_json::Value,
    scope: Scope,
    executions: serde_json::Value,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Capsule {
    version: u8,
    ordinal: u64,
    at_ms: u64,
    identity: crate::identity::Identity,
    markets: Vec<SavedMarket>,
    assets: Vec<Asset>,
    redemptions: Vec<pm_venue::ConfirmedRedemption>,
    work: Vec<crate::redemption_work::Work>,
    cost_releases: Vec<crate::automation::CostRelease>,
    budget_taken: BTreeSet<[u8; 32]>,
}
#[derive(Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum Key {
    Market(u64),
    Slug(String),
    Condition([u8; 32]),
    Instrument([u8; 32]),
    Conversion([u8; 32]),
    Ordinal(u64),
}
impl Key {
    fn hash(&self) -> Result<[u8; 32]> {
        Ok(pm_codec::sha256(&serde_json::to_vec(&(
            "authenticated-market-key-v1",
            self,
        ))?))
    }
    fn matches(&self, c: &Capsule) -> bool {
        match self {
            Self::Market(id) => c.markets.iter().any(|m| m.config.id == *id),
            Self::Slug(slug) => c.markets.iter().any(|m| m.tracked.metadata.slug == *slug),
            Self::Condition(id) => c
                .markets
                .iter()
                .any(|m| m.tracked.metadata.condition == *id),
            Self::Instrument(id) => c
                .markets
                .iter()
                .any(|m| m.tracked.metadata.instruments.contains(id)),
            Self::Conversion(tx) => c.redemptions.iter().any(|r| r.transaction == *tx),
            Self::Ordinal(n) => c.ordinal == *n,
        }
    }
}
fn admission_keys(data: &pm_feeds::MarketData) -> Result<Vec<Key>> {
    let mut keys = vec![
        Key::Market(
            data.id
                .parse()
                .map_err(|_| Error::Invalid("market archive identifier"))?,
        ),
        Key::Slug(data.slug.clone()),
        Key::Condition(data.condition),
    ];
    keys.extend(data.instruments.iter().copied().map(Key::Instrument));
    Ok(keys)
}
impl Capsule {
    fn capture(account: &Account, ids: &[u64]) -> Result<Self> {
        account.check_market_retirement(ids, true)?;
        let history = account
            .history
            .as_ref()
            .ok_or(Error::Invalid("market archive history"))?;
        let state = account
            .automation
            .as_ref()
            .ok_or(Error::Invalid("market archive strategy"))?;
        let cycle = state
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("market archive cycle"))?;
        let markets = ids
            .iter()
            .map(|id| {
                Ok(SavedMarket {
                    config: state.market(*id)?.clone(),
                    tracked: cycle
                        .markets
                        .get(id)
                        .ok_or(Error::Invalid("market archive metadata"))?
                        .clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let tokens = account.retirement_tokens(ids)?;
        let views = account.portfolio_view()?;
        let views: std::collections::BTreeMap<_, _> = account.instrument_ids().zip(views).collect();
        let mut assets = Vec::new();
        for id in &tokens {
            let instrument = account.instrument(*id)?;
            let mut token = [0; 78];
            assets.push(Asset {
                config: Config {
                    token: id.write_decimal(&mut token)?.into(),
                    tick: format!("0.{:04}", instrument.tick.pips()),
                },
                share_fees: account.execution.book().ledger(*id)?.share_fees().micros(),
                converted: account.execution.book().converted(*id),
                balance_binding: instrument
                    .balances
                    .as_ref()
                    .ok_or(Error::Invalid("market archive balance"))?
                    .binding
                    .clone(),
                qualification: serde_json::to_value(
                    views
                        .get(id)
                        .ok_or(Error::Invalid("market archive qualification"))?,
                )?,
                scope: history
                    .scopes
                    .get(id)
                    .ok_or(Error::Invalid("market archive scan"))?
                    .clone(),
                executions: history.executions.asset_view(*id),
            });
        }
        let has = |id: &[u8; 32]| tokens.iter().any(|t| t.bytes() == *id);
        Ok(Self {
            version: 1,
            ordinal: history
                .markets
                .groups
                .checked_add(1)
                .ok_or(Error::Invalid("market archive ordinal"))?,
            at_ms: state.now,
            identity: account.identity,
            markets,
            assets,
            redemptions: account
                .redemptions
                .iter()
                .filter(|r| r.positions.iter().any(|p| has(&p.instrument)))
                .cloned()
                .collect(),
            work: account
                .redemption_work
                .iter()
                .filter(|(id, _)| ids.contains(id))
                .map(|(_, w)| w.clone())
                .collect(),
            cost_releases: state
                .cost_releases
                .iter()
                .filter(|r| has(&r.instrument))
                .cloned()
                .collect(),
            budget_taken: state
                .budget_taken
                .iter()
                .filter(|id| has(id))
                .copied()
                .collect(),
        })
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        require(
            bytes.len() <= crate::history_store::VALUE_LIMIT,
            "market archive capsule bound",
        )?;
        Ok(bytes)
    }
    fn digest(&self) -> Result<[u8; 32]> {
        Ok(pm_codec::sha256(&self.bytes()?))
    }
    fn keys(&self) -> Result<Vec<[u8; 32]>> {
        let mut keys = vec![Key::Ordinal(self.ordinal)];
        for m in &self.markets {
            keys.extend(admission_keys(&m.tracked.metadata)?);
        }
        keys.extend(
            self.redemptions
                .iter()
                .map(|r| Key::Conversion(r.transaction)),
        );
        keys.iter().map(Key::hash).collect()
    }
}
impl Cache {
    fn market_get(&mut self, account: &Account, key: Key) -> Result<Option<Capsule>> {
        self.check()?;
        let Some(bytes) = self.store.get(key.hash()?)? else {
            return Ok(None);
        };
        self.poisoned = true;
        let capsule: Capsule = serde_json::from_slice(&bytes)?;
        require(
            capsule.version == 1
                && capsule.identity == account.identity
                && key.matches(&capsule)
                && account
                    .history
                    .as_ref()
                    .is_some_and(|h| capsule.ordinal > 0 && capsule.ordinal <= h.markets.groups),
            "market archive identity",
        )?;
        self.poisoned = false;
        Ok(Some(capsule))
    }
    pub fn market_view(&mut self, account: &Account, id: u64) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(
            self.market_get(account, Key::Market(id))?
                .ok_or(Error::Invalid("unknown historical market"))?,
        )?)
    }
    pub fn retire_markets_event(&self, account: &Account, ids: &[u64]) -> Result<Event> {
        Ok(Event::RetireMarkets {
            markets: ids.to_vec(),
            digest: Capsule::capture(account, ids)?.digest()?,
        })
    }
    pub(super) fn prepare_markets(
        &mut self,
        c: &Capsule,
    ) -> Result<crate::history_store::Prepared> {
        self.store.prepare(&c.keys()?, c.bytes()?)
    }
    pub(super) fn preview_markets(
        &mut self,
        account: &mut Account,
        ids: &[u64],
        digest: [u8; 32],
    ) -> Result<Capsule> {
        let c = Capsule::capture(account, ids)?;
        require(c.digest()? == digest, "market archive capsule differs")?;
        self.prepare_markets(&c)?;
        let tokens = account.retirement_tokens(ids)?;
        let primary = account
            .retirement_primary(&tokens)?
            .ok_or(Error::Invalid("market archive primary"))?;
        let history = state(account)?;
        history.markets.retire(&c)?;
        history.executions.retire_assets(&tokens);
        history.scopes.retain(|id, _| !tokens.contains(id));
        account.execution.retire_instruments(&tokens)?;
        if tokens.contains(&account.primary.id) {
            account.primary = account
                .additional
                .remove(&primary)
                .ok_or(Error::Invalid("market archive replacement"))?;
        }
        account.additional.retain(|id, _| !tokens.contains(id));
        account.redemptions.retain(|r| {
            !c.redemptions
                .iter()
                .any(|old| old.transaction == r.transaction)
        });
        account.redemption_work.retain(|id, _| !ids.contains(id));
        account
            .redemption_balances
            .retain(|id| !tokens.contains(id));
        account
            .automation
            .as_mut()
            .ok_or(Error::Invalid("market archive strategy"))?
            .retire_markets(ids, &tokens)?;
        Ok(c)
    }
    /// The serial owner invokes this for both live planning and journal replay.
    /// No serialized caller-provided historical context can bypass this lookup.
    pub fn check_market_admission(
        &mut self,
        account: &Account,
        event: &crate::automation::Event,
    ) -> Result<()> {
        if account
            .history
            .as_ref()
            .is_none_or(|h| h.markets.markets == 0)
        {
            return Ok(());
        }
        let crate::automation::Input::Cycle { source } = &event.input else {
            return Ok(());
        };
        let crate::automation::cycle::Input::Reply { reply, .. } = source.as_ref() else {
            return Ok(());
        };
        let keys = match &reply.request {
            pm_feeds::LifecycleRequest::Discover { slug } => {
                let Some(cycle) = account.automation.as_ref().and_then(|s| s.cycle.as_ref()) else {
                    return Ok(());
                };
                let Ok(data) = pm_feeds::discover_market(
                    reply.body.as_bytes(),
                    &cycle.policy.gamma_origin,
                    slug,
                ) else {
                    return Ok(());
                };
                admission_keys(&data)?
            }
            pm_feeds::LifecycleRequest::Resolve { condition } => vec![Key::Condition(*condition)],
        };
        for key in keys {
            require(
                self.market_get(account, key)?.is_none(),
                "retired market identity; admission held",
            )?;
        }
        Ok(())
    }
}
