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
const BTC5_TRIAL_SECS: u64 = 3_600;
const BTC5_ORDER_TICK_PIPS: u32 = 100;
pub(crate) const WVM_SAFE_SALT_VERSION: u8 = 4;
pub(crate) const WVM_POST_REJECTION_VERSION: u8 = 5;
pub(crate) const WVM_PRESIGN_VERSION: u8 = 6;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DualMmBtc5 {
    pub window_loss_micros: i64,
    pub cumulative_loss_micros: i64,
    #[serde(default)]
    pub defensive_loss_micros: Option<i64>,
    pub take_profit_micros: i64,
    pub fee_rate_ppm: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub admit_partial_gtc_matches: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hedge_stability_depth_multiple: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WvmBtc5 {
    pub window_count: u64,
    pub total_cost_micros: i64,
    // Explicit null opts in. Missing fields must never disable a pilot guard.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub window_loss_micros: Option<i64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub cumulative_loss_micros: Option<i64>,
}
impl WvmBtc5 {
    pub const PARAMETER_REF: &str = crate::wvm_strategy::Strategy::BASELINE_REFERENCE;
    pub const PAPER_TOTAL_COST: i64 = 200_000_000;

    pub fn paper_aligned(&self) -> bool {
        self.total_cost_micros == Self::PAPER_TOTAL_COST
            && self.window_loss_micros.is_none()
            && self.cumulative_loss_micros.is_none()
    }

    pub fn check(&self) -> Result<()> {
        let bounded = self
            .window_loss_micros
            .zip(self.cumulative_loss_micros)
            .is_some_and(|(window, cumulative)| {
                (1..=Self::PAPER_TOTAL_COST).contains(&self.total_cost_micros)
                    && (1..=self.total_cost_micros).contains(&cumulative)
                    && (1..=cumulative.min(100_000_000)).contains(&window)
            });
        require(
            matches!(self.window_count, 1 | 5..=10) && (bounded || self.paper_aligned()),
            "WVM pilot window count or budget",
        )
    }

    pub fn params(&self) -> super::config::Params {
        crate::wvm_strategy::Strategy::default().execution_params(self.total_cost_micros)
    }
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub btc5_trial_start_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dual_mm_btc5: Option<DualMmBtc5>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wvm_btc5: Option<WvmBtc5>,
}
impl Policy {
    pub fn check(&self) -> Result<()> {
        if let Some(wvm) = &self.wvm_btc5 {
            wvm.check()?;
        }
        require(
            matches!(self.version, 1..=WVM_PRESIGN_VERSION)
                && (self.version != 3 || self.dual_mm_btc5.is_some() || self.wvm_btc5.is_some())
                && (self.version < WVM_SAFE_SALT_VERSION || self.wvm_btc5.is_some())
                && self.wvm_btc5.as_ref().is_none_or(|_| {
                    self.version >= 2
                        && self.dual_mm_btc5.is_none()
                        && self.btc5_trial_start_s.is_some()
                        && self.quote_delay_s == 0
                        && self.quote_cutoff_s == 30
                })
                && !self.symbols.is_empty()
                && self.symbols.len() <= 2
                && self.symbols.iter().collect::<BTreeSet<_>>().len() == self.symbols.len()
                && self.book_provider != [0; 32]
                && self.quote_delay_s < 300
                && self.quote_cutoff_s < 300
                && add(self.quote_delay_s, self.quote_cutoff_s)? < 300
                && (1000..=600_000).contains(&self.settlement_delay_ms)
                && self.dual_mm_btc5.as_ref().is_none_or(|p| {
                    self.version >= 2
                        && self.btc5_trial_start_s.is_some()
                        && p.window_loss_micros > 0
                        && p.defensive_loss_micros
                            .is_none_or(|n| n > 0 && n <= p.window_loss_micros)
                        && p.window_loss_micros <= p.cumulative_loss_micros
                        && p.take_profit_micros > 0
                        && (1..=1_000_000).contains(&p.fee_rate_ppm)
                        && p.hedge_stability_depth_multiple
                            .is_none_or(|n| matches!(n, 4 | 8))
                })
                && self.btc5_trial_start_s.is_none_or(|start| {
                    self.symbols.as_slice() == [Symbol::Btc]
                        && start > 0
                        && start.is_multiple_of(300)
                        && start
                            .checked_add(self.trial_seconds())
                            .and_then(|end| end.checked_mul(1_000_000_000))
                            .is_some()
                }),
            "paired cycle policy",
        )?;
        let client = LifecycleClient::new(&self.gamma_origin, &self.data_origin)?;
        require(
            client.origins() == (self.gamma_origin.as_str(), self.data_origin.as_str()),
            "paired cycle canonical origins",
        )
    }
    fn trial_seconds(&self) -> u64 {
        self.wvm_btc5
            .as_ref()
            .map_or(BTC5_TRIAL_SECS, |wvm| wvm.window_count.saturating_mul(300))
    }
    pub fn trial_end(&self) -> Option<u64> {
        self.btc5_trial_start_s?.checked_add(self.trial_seconds())
    }
    pub fn allows_market_start(&self, at: u64) -> bool {
        self.btc5_trial_start_s.is_none_or(|start| {
            self.trial_end()
                .is_some_and(|end| (start..end).contains(&at))
        })
    }
    #[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
    pub fn resolution(&self, body: &[u8], market: &MarketData) -> Result<Option<Resolution>> {
        Ok(match self.version {
            1 => pm_feeds::parse_resolution(body, market.condition)?,
            2 | 3 => pm_feeds::parse_market_resolution(body, market)?,
            _ => return Err(Error::Invalid("paired cycle policy")),
        })
    }
    pub fn discovery(&self, now: u64) -> Result<Vec<LifecycleRequest>> {
        let start = (now / 300_000)
            .checked_mul(300)
            .ok_or(Error::Invalid("paired cycle time"))?;
        let mut requests = Vec::new();
        for s in &self.symbols {
            for at in [start, add(start, 300)?]
                .into_iter()
                .filter(|at| self.allows_market_start(*at))
            {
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
    pub(crate) fn fixed_cent_grid(&self) -> bool {
        self.version >= 3
    }

    #[cfg(feature = "auto-strategy")]
    pub(crate) fn order_salt(&self, salt: u64) -> u64 {
        if self.version >= WVM_SAFE_SALT_VERSION {
            // CLOB receives this as a JSON number. Keep it positive and exactly
            // representable by signed 64-bit and binary64 JSON decoders.
            (1 << 52) | (salt & ((1 << 52) - 1))
        } else {
            salt
        }
    }

    #[cfg(feature = "auto-strategy")]
    pub(crate) fn presign_timestamp(&self, now: u64) -> Option<u64> {
        (self.version >= WVM_PRESIGN_VERSION).then(|| now.saturating_sub(now % 1_000))
    }

    pub(crate) fn accepts_depth_tick(&self, order_tick_pips: u32, venue_tick_pips: u32) -> bool {
        order_tick_pips == venue_tick_pips
            || (self.fixed_cent_grid()
                && order_tick_pips == BTC5_ORDER_TICK_PIPS
                && venue_tick_pips == 10)
    }

    pub fn market(&self, data: &MarketData) -> Result<Market> {
        let id: u64 = data
            .id
            .parse()
            .map_err(|_| Error::Invalid("paired market id"))?;
        let start_s = data.start_ns.ok_or(Error::Invalid("paired market start"))? / 1_000_000_000;
        require(
            self.allows_market_start(start_s),
            "market outside BTC5 trial schedule",
        )?;
        let tick_pips = if self.fixed_cent_grid() {
            // Keep all order limits on the grid that is valid before and after
            // the venue switches between cent and tenth-of-a-cent prices.
            require(
                self.accepts_depth_tick(BTC5_ORDER_TICK_PIPS, data.tick_pips),
                "unsupported BTC5 venue tick",
            )?;
            BTC5_ORDER_TICK_PIPS
        } else {
            data.tick_pips
        };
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
            tick_pips,
            min_qty_micros: data.minimum_micros,
        })
    }
}
