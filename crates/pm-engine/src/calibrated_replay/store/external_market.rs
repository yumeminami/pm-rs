//! Deterministic venue binding for the public-data-only Paper ledger.
#[cfg(all(unix, feature = "strategy"))]
use super::add;
use super::{Market, Series};
use crate::{require, Error, Result};
#[cfg(any(test, all(unix, feature = "strategy")))]
use pm_feeds::outcome_venues;
use pm_feeds::outcome_venues::Venue;
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ExternalMarket {
    pub venue: Venue,
    pub id: String,
    pub threshold: String,
    pub collateral: String,
    pub settlement_fee_ppm: u32,
}

fn identity(venue: Venue, id: &str, namespace: &str) -> [u8; 32] {
    pm_codec::sha256(format!("outcome-paper:{venue:?}:{namespace}:{id}").as_bytes())
}

impl ExternalMarket {
    #[cfg(any(test, all(unix, feature = "strategy")))]
    pub fn bind(market: &outcome_venues::Market, settlement_fee_ppm: u32) -> Result<Market> {
        let external = Self {
            venue: market.venue,
            id: market.id.clone(),
            threshold: market
                .threshold
                .clone()
                .ok_or(Error::Invalid("external Paper missing threshold"))?,
            collateral: market.collateral.clone(),
            settlement_fee_ppm,
        };
        require(
            market.expires_at_ms.is_multiple_of(300_000),
            "external Paper period",
        )?;
        let start = market.expires_at_ms.saturating_sub(300_000);
        if let Some(real_start) = market.starts_at_ms {
            require(start == real_start, "external Paper window identity")?;
        }
        let result = external.market(start.checked_div(1_000).unwrap_or_default())?;
        external.validate(&result)?;
        Ok(result)
    }

    fn market(&self, start_s: u64) -> Result<Market> {
        let token = |name| -> Result<String> {
            let id = InstrumentId::new(identity(self.venue, &self.id, name))?;
            Ok(id.write_decimal(&mut [0; 78])?.into())
        };
        Ok(Market {
            series: Series::Btc5,
            start_s,
            slug: self.id.clone(),
            condition_id: format!(
                "0x{}",
                hex::encode(identity(self.venue, &self.id, "market"))
            ),
            up_token: token("yes")?,
            down_token: token("no")?,
            external: Some(self.clone()),
        })
    }

    pub fn validate(&self, market: &Market) -> Result<()> {
        let valid_id = match self.venue {
            Venue::Okx => {
                self.id.starts_with("BTC-UPDOWN-5MIN-")
                    && self
                        .id
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
                    && self.collateral == "USDT"
                    && self.settlement_fee_ppm == 0
            }
            Venue::Hyperliquid => {
                self.id
                    .strip_prefix('#')
                    .and_then(|text| text.strip_suffix('0'))
                    .and_then(|text| text.parse::<u64>().ok())
                    .is_some()
                    && self.collateral == "USDC"
                    && self.settlement_fee_ppm <= 20_000
            }
        };
        require(
            valid_id
                && self.id.len() <= 64
                && market.start_s > 0
                && market.start_s.is_multiple_of(300)
                && pm_feeds::reference_micros(&self.threshold).is_ok_and(|price| price > 0)
                && self.market(market.start_s)? == *market,
            "external Paper market scope",
        )?;
        market.end_ms()?;
        Ok(())
    }

    #[cfg(all(unix, feature = "strategy"))]
    pub fn public_market(&self, start_ms: u64) -> Result<outcome_venues::Market> {
        let (label, market_type, settlement_reference, starts_at_ms) = match self.venue {
            Venue::Okx => (
                "BTC 5m Up / Down",
                "rolling_up_down",
                "OKX BTC-USDT index",
                Some(start_ms),
            ),
            Venue::Hyperliquid => (
                "BTC 5m close threshold",
                "close_threshold",
                "Hyperliquid BTC perpetual 5m candle close",
                None,
            ),
        };
        Ok(outcome_venues::Market {
            venue: self.venue,
            id: self.id.clone(),
            label,
            market_type,
            settlement_reference,
            starts_at_ms,
            expires_at_ms: add(start_ms, 300_000)?,
            threshold: Some(self.threshold.clone()),
            collateral: self.collateral.clone(),
        })
    }

    pub fn net_payout(&self, gross_micros: i64) -> Result<i64> {
        require(
            (0..=1_000_000).contains(&gross_micros),
            "external Paper payout fraction",
        )?;
        let fee = super::super::ceil(
            i128::from(gross_micros)
                .checked_mul(self.settlement_fee_ppm.into())
                .ok_or(Error::Invalid("external Paper settlement fee"))?,
            1_000_000,
        )?;
        Ok(gross_micros.saturating_sub(fee))
    }
}
