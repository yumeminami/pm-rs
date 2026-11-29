//! Shared finite-window discovery policy and normalized market identities.
use super::{
    add,
    config::{Market, Symbol},
};
use crate::{require, Error, Result};
#[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
use pm_feeds::Resolution;
use pm_feeds::{LifecycleClient, LifecycleRequest, MarketData};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const METADATA_AGE_MS: u64 = 30_000;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub version: u8,
    pub symbols: Vec<Symbol>,
    pub gamma_origin: String,
    pub data_origin: String,
    pub book_provider: [u8; 32],
    pub quote_delay_s: u64,
    pub quote_cutoff_s: u64,
    pub settlement_delay_ms: u64,
}
impl Policy {
    pub fn check(&self) -> Result<()> {
        require(
            matches!(self.version, 1 | 2)
                && !self.symbols.is_empty()
                && self.symbols.len() <= 2
                && self.symbols.iter().collect::<BTreeSet<_>>().len() == self.symbols.len()
                && self.book_provider != [0; 32]
                && self.quote_delay_s < 300
                && self.quote_cutoff_s < 300
                && add(self.quote_delay_s, self.quote_cutoff_s)? < 300
                && (1000..=600_000).contains(&self.settlement_delay_ms),
            "paired cycle policy",
        )?;
        let client = LifecycleClient::new(&self.gamma_origin, &self.data_origin)?;
        require(
            client.origins() == (self.gamma_origin.as_str(), self.data_origin.as_str()),
            "paired cycle canonical origins",
        )
    }
    #[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
    pub fn resolution(&self, body: &[u8], market: &MarketData) -> Result<Option<Resolution>> {
        Ok(match self.version {
            1 => pm_feeds::parse_resolution(body, market.condition)?,
            2 => pm_feeds::parse_market_resolution(body, market)?,
            _ => return Err(Error::Invalid("paired cycle policy")),
        })
    }
    pub fn discovery(&self, now: u64) -> Result<Vec<LifecycleRequest>> {
        let start = (now / 300_000)
            .checked_mul(300)
            .ok_or(Error::Invalid("paired cycle time"))?;
        let mut requests = Vec::new();
        for s in &self.symbols {
            for at in [start, add(start, 300)?] {
                requests.push(LifecycleRequest::Discover {
                    slug: format!(
                        "{}-updown-5m-{at}",
                        if *s == Symbol::Btc { "btc" } else { "eth" }
                    ),
                });
            }
        }
        Ok(requests)
    }
}

impl Policy {
    pub fn market(&self, data: &MarketData) -> Result<Market> {
        let id: u64 = data
            .id
            .parse()
            .map_err(|_| Error::Invalid("paired market id"))?;
        let start_s = data.start_ns.ok_or(Error::Invalid("paired market start"))? / 1_000_000_000;
        let token = |label: &str| -> Result<String> {
            let index = data
                .labels
                .iter()
                .position(|s| s == label)
                .ok_or(Error::Invalid("paired market label"))?;
            let mut buf = [0; 78];
            Ok(InstrumentId::new(
                *data
                    .instruments
                    .get(index)
                    .ok_or(Error::Invalid("paired market token"))?,
            )?
            .write_decimal(&mut buf)?
            .to_owned())
        };
        Ok(Market {
            id,
            symbol: if data.slug.starts_with("btc-") {
                Symbol::Btc
            } else {
                Symbol::Eth
            },
            start_s,
            quote_start_s: add(start_s, self.quote_delay_s)?,
            quote_end_s: add(start_s, 300)?
                .checked_sub(self.quote_cutoff_s)
                .ok_or(Error::Invalid("paired quote cutoff"))?,
            up: token("Up")?,
            down: token("Down")?,
            tick_pips: data.tick_pips,
            min_qty_micros: data.minimum_micros,
        })
    }
}
