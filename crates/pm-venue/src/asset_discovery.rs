//! Bounded asset-wide trade facts. The owner, not this reader, adopts known IDs.
//! Preserve allocation identity so a known hash with a wrong owner is rejected.
use crate::{discovery, require, ApiCredentials, DiscoveredTrade, DiscoveryPage, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const ASSET_ALLOCATION_LIMIT: usize = 1000;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TradeAllocation {
    pub order_hash: [u8; 32],
    pub owner_sha256: [u8; 32],
    pub wallet: [u8; 20],
    pub instrument: [u8; 32],
    pub buy: bool,
    pub trade: DiscoveredTrade,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AssetPage {
    pub provider: [u8; 32],
    pub owner_sha256: [u8; 32],
    pub wallet: [u8; 20],
    pub instrument: [u8; 32],
    pub timestamp: u64,
    pub cursor: String,
    pub next_cursor: Option<String>,
    pub response_sha256: [u8; 32],
    pub response_len: usize,
    pub allocations: Vec<TradeAllocation>,
}
impl AssetPage {
    pub fn order_page(
        &self,
        hash: [u8; 32],
        buy: bool,
        trades: Vec<DiscoveredTrade>,
    ) -> DiscoveryPage {
        DiscoveryPage {
            provider: self.provider,
            owner_sha256: self.owner_sha256,
            order_hash: hash,
            wallet: self.wallet,
            instrument: self.instrument,
            buy,
            timestamp: self.timestamp,
            cursor: self.cursor.clone(),
            next_cursor: None,
            response_sha256: self.response_sha256,
            response_len: self.response_len,
            trades,
        }
    }
    pub fn validate(&self) -> Result<()> {
        let mut scope = self.order_page([1; 32], true, Vec::new());
        scope.next_cursor = self.next_cursor.clone();
        scope.validate()?;
        require(
            self.allocations.len() <= ASSET_ALLOCATION_LIMIT,
            "asset allocation bound",
        )?;
        let mut ids = BTreeSet::new();
        for a in &self.allocations {
            require(
                a.order_hash != [0; 32]
                    && a.wallet != [0; 20]
                    && a.instrument != [0; 32]
                    && ids.insert((a.order_hash, &a.trade.trade_id)),
                "asset allocation identity",
            )?;
            a.trade.validate()?;
        }
        Ok(())
    }
}
pub fn fetch_asset_trades(
    origin: &str,
    credentials: &ApiCredentials,
    wallet: [u8; 20],
    instrument: pm_types::InstrumentId,
    cursor: &str,
    timestamp: u64,
) -> Result<AssetPage> {
    fetch_scoped_trades(
        origin,
        credentials,
        wallet,
        instrument,
        None,
        cursor,
        timestamp,
    )
}

/// CLOB indexes an aggregate maker trade by its top-level (taker) token.
/// Query by condition to discover allocations on the complementary outcome.
/// The returned page still projects the requested instrument in the ledger.
pub fn fetch_market_asset_trades(
    origin: &str,
    credentials: &ApiCredentials,
    wallet: [u8; 20],
    instrument: pm_types::InstrumentId,
    condition: [u8; 32],
    cursor: &str,
    timestamp: u64,
) -> Result<AssetPage> {
    fetch_scoped_trades(
        origin,
        credentials,
        wallet,
        instrument,
        Some(condition),
        cursor,
        timestamp,
    )
}

fn fetch_scoped_trades(
    origin: &str,
    credentials: &ApiCredentials,
    wallet: [u8; 20],
    instrument: pm_types::InstrumentId,
    condition: Option<[u8; 32]>,
    cursor: &str,
    timestamp: u64,
) -> Result<AssetPage> {
    let scope = condition.map_or(
        discovery::TradeScope::Asset(instrument),
        discovery::TradeScope::Market,
    );
    let (endpoint, reply) =
        discovery::read_scope(origin, credentials, wallet, scope, cursor, timestamp)?;
    let fault = || discovery::reply_fault(&reply);
    let (allocations, next_cursor) =
        crate::trades::asset_allocations(&reply.body, condition).map_err(|_| fault())?;
    let result = AssetPage {
        provider: endpoint.identity,
        owner_sha256: pm_codec::sha256(credentials.owner().as_bytes()),
        wallet,
        instrument: instrument.bytes(),
        timestamp,
        cursor: cursor.into(),
        next_cursor,
        response_sha256: pm_codec::sha256(&reply.body),
        response_len: reply.body.len(),
        allocations,
    };
    result.validate().map_err(|_| fault())?;
    Ok(result)
}
