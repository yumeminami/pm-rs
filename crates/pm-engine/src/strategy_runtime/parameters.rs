//! Shared effective parameter schema; paired wire bytes remain unchanged.
use super::config::{Config, Params, Symbol};
use crate::{require, Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub symbol: Symbol,
    pub shrink_ppt: i64,
    pub delta_ppt: i64,
    pub maker_edge_ppt: i64,
    pub taker_edge_ppt: i64,
    pub fee_rate_ppt: i64,
    pub base_qty_micros: i64,
    pub market_net_micros: i64,
    pub market_cost_micros: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub version: u8,
    pub reference: String,
    pub total_net_micros: i64,
    pub total_cost_micros: i64,
    pub profiles: [Profile; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3_budget_taker: Option<super::budget::Profile>,
}
impl Document {
    pub fn opening(config: &Config) -> Self {
        let p = &config.params;
        Self {
            version: 1,
            reference: config.parameter_ref.clone(),
            total_net_micros: p.total_net_micros,
            total_cost_micros: p.total_cost_micros,
            profiles: [Symbol::Btc, Symbol::Eth].map(|symbol| Profile {
                symbol,
                shrink_ppt: p.shrink_ppt,
                delta_ppt: p.delta_ppt,
                maker_edge_ppt: p.maker_edge_ppt,
                taker_edge_ppt: p.taker_edge_ppt,
                fee_rate_ppt: p.fee_rate_ppt,
                base_qty_micros: p.base_qty_micros,
                market_net_micros: p.market_net_micros,
                market_cost_micros: p.market_cost_micros,
            }),
            v3_budget_taker: None,
        }
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        require(
            bytes.len() <= pm_ctl::PAIRED_DOCUMENT_LIMIT,
            "paired parameters bound",
        )?;
        let document: Self = serde_json::from_slice(bytes)?;
        document.check()?;
        Ok(document)
    }
    pub fn check(&self) -> Result<()> {
        require(self.version == 1, "paired parameters version")?;
        require(
            !self.reference.is_empty()
                && self.reference.len() <= 128
                && self.reference.bytes().all(|b| b.is_ascii_graphic()),
            "paired parameter reference",
        )?;
        require(
            self.profiles
                .iter()
                .map(|p| p.symbol)
                .eq([Symbol::Btc, Symbol::Eth]),
            "paired parameter profile order/identity",
        )?;
        for symbol in [Symbol::Btc, Symbol::Eth] {
            self.params(symbol)?.check()?;
        }
        if let Some(budget) = &self.v3_budget_taker {
            budget.check()?;
            for profile in &self.profiles {
                require(
                    budget.limits(profile.symbol).is_none()
                        || budget.fee_rate_bound_ppt >= profile.fee_rate_ppt,
                    "automatic budget fee bound below policy rate",
                )?;
            }
        }
        require(
            serde_json::to_vec(self)?.len() <= pm_ctl::PAIRED_DOCUMENT_LIMIT,
            "paired parameters bound",
        )
    }
    pub fn params(&self, symbol: Symbol) -> Result<Params> {
        let p = self
            .profiles
            .iter()
            .find(|p| p.symbol == symbol)
            .ok_or(Error::Invalid("paired parameter symbol"))?;
        Ok(Params {
            shrink_ppt: p.shrink_ppt,
            delta_ppt: p.delta_ppt,
            maker_edge_ppt: p.maker_edge_ppt,
            taker_edge_ppt: p.taker_edge_ppt,
            fee_rate_ppt: p.fee_rate_ppt,
            base_qty_micros: p.base_qty_micros,
            market_net_micros: p.market_net_micros,
            market_cost_micros: p.market_cost_micros,
            total_net_micros: self.total_net_micros,
            total_cost_micros: self.total_cost_micros,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
pub struct Applied {
    pub revision: u64,
    pub previous: Option<[u8; 32]>,
    pub sequence: u64,
    pub at_ms: u64,
    pub document: Document,
}
pub fn fingerprint(raw: &str) -> Result<[u8; 32]> {
    require(pm_ctl::valid_sha256(raw), "paired parameter fingerprint")?;
    let mut value = [0; 32];
    hex::decode_to_slice(raw, &mut value)
        .map_err(|_| Error::Invalid("paired parameter fingerprint"))?;
    Ok(value)
}
impl Applied {
    pub fn opening(config: &Config) -> Self {
        Self {
            revision: 0,
            previous: None,
            sequence: 0,
            at_ms: 0,
            document: Document::opening(config),
        }
    }
    pub fn hash(&self) -> Result<[u8; 32]> {
        Ok(pm_codec::sha256(&serde_json::to_vec(self)?))
    }
    pub fn view(&self) -> Result<serde_json::Value> {
        let mut value = serde_json::to_value(self)?;
        value
            .as_object_mut()
            .ok_or(Error::Invalid("paired parameter view"))?
            .insert(
                "sha256".into(),
                serde_json::json!(hex::encode(self.hash()?)),
            );
        Ok(value)
    }
}
