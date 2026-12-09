//! Versioned BTC5 signal parameters shared by the paper and execution owners.
#[cfg(any(feature = "paper", feature = "auto-strategy"))]
use crate::{require, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Strategy {
    pub version: u8,
    pub reference: String,
    pub shrink_ppt: i64,
    pub delta_ppt: i64,
    pub maker_edge_ppt: i64,
    pub taker_edge_ppt: i64,
    pub fee_rate_ppm: u32,
    pub base_qty_micros: i64,
    pub market_net_micros: i64,
    pub market_cost_micros: i64,
    pub total_net_micros: i64,
}

impl Default for Strategy {
    fn default() -> Self {
        Self {
            version: 1,
            reference: Self::BASELINE_REFERENCE.into(),
            shrink_ppt: 250_000_000_000,
            delta_ppt: 5_000_000_000,
            maker_edge_ppt: 20_000_000_000,
            taker_edge_ppt: 15_000_000_000,
            fee_rate_ppm: 50_000,
            base_qty_micros: 17_000_000,
            market_net_micros: 20_000_000,
            market_cost_micros: 100_000_000,
            total_net_micros: 40_000_000,
        }
    }
}

impl Strategy {
    pub const BASELINE_REFERENCE: &'static str = "wvm-btc5-paper-79a610e-v1";

    #[cfg(any(feature = "paper", feature = "auto-strategy"))]
    pub fn check(&self) -> Result<()> {
        require(
            self.version == 1
                && !self.reference.is_empty()
                && self.reference.len() <= 128
                && self.reference.bytes().all(|c| c.is_ascii_graphic())
                && [
                    self.shrink_ppt,
                    self.delta_ppt,
                    self.maker_edge_ppt,
                    self.taker_edge_ppt,
                ]
                .into_iter()
                .all(|v| (0..=1_000_000_000_000).contains(&v))
                && self.fee_rate_ppm <= 1_000_000
                && self.base_qty_micros > 0
                && self.market_net_micros > 0
                && self.market_cost_micros > 0
                && self.total_net_micros >= self.market_net_micros,
            "WVM BTC5 strategy parameters",
        )
    }

    #[cfg(any(feature = "paper", feature = "auto-strategy"))]
    pub fn hash(&self) -> Result<String> {
        self.check()?;
        Ok(hex::encode(pm_codec::sha256(&serde_json::to_vec(self)?)))
    }

    #[cfg(feature = "auto-strategy")]
    pub fn shadow_reference(&self) -> Result<String> {
        Ok(format!("wvm-shadow:{}", self.hash()?))
    }

    #[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
    pub fn execution_params(
        &self,
        total_cost_micros: i64,
    ) -> crate::strategy_runtime::config::Params {
        crate::strategy_runtime::config::Params {
            shrink_ppt: self.shrink_ppt,
            delta_ppt: self.delta_ppt,
            maker_edge_ppt: self.maker_edge_ppt,
            taker_edge_ppt: self.taker_edge_ppt,
            fee_rate_ppt: i64::from(self.fee_rate_ppm).saturating_mul(1_000_000),
            base_qty_micros: self.base_qty_micros,
            market_net_micros: self.market_net_micros,
            market_cost_micros: self.market_cost_micros,
            total_net_micros: self.total_net_micros,
            total_cost_micros,
        }
    }
}
