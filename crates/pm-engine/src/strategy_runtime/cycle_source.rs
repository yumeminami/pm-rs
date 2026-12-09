//! Shared stream/lifecycle endpoint configuration; credentials stay separate.
use crate::Result;
use pm_feeds::{ReferenceConfig, StreamConfig};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CycleConfig {
    pub gamma_origin: String,
    pub data_origin: String,
    pub market_endpoint: String,
    #[serde(default)]
    pub market_proxy: Option<String>,
    #[serde(default)]
    pub lifecycle_proxy: Option<String>,
    pub quote_delay_s: u64,
    pub quote_cutoff_s: u64,
    pub settlement_delay_ms: u64,
    #[serde(default)]
    pub btc5_fixed_cent_grid: bool,
    #[serde(default)]
    pub wvm_safe_order_salt: bool,
    #[serde(default)]
    pub wvm_proven_post_rejections: bool,
    #[serde(default)]
    pub wvm_presign_slots: bool,
    #[serde(default)]
    pub btc5_trial_start_s: Option<u64>,
    #[serde(default)]
    pub dual_mm_btc5: Option<super::lifecycle::DualMmBtc5>,
    #[serde(default)]
    pub wvm_btc5: Option<super::lifecycle::WvmBtc5>,
}
impl CycleConfig {
    pub fn source(&self, condition: [u8; 32]) -> StreamConfig {
        StreamConfig {
            version: 1,
            endpoint: self.market_endpoint.clone(),
            condition_id: format!("0x{}", hex::encode(condition)),
            proxy: self.market_proxy.clone(),
        }
    }
    pub fn policy(&self, reference: &ReferenceConfig) -> Result<super::lifecycle::Policy> {
        crate::require(
            self.wvm_btc5.is_none(),
            "WVM requires the authenticated owner",
        )?;
        self.policy_for_symbols(&reference.symbols)
    }
    pub(crate) fn policy_for_symbols(
        &self,
        symbols: &[pm_feeds::ReferenceSymbol],
    ) -> Result<super::lifecycle::Policy> {
        crate::require(
            (!self.wvm_safe_order_salt || self.btc5_fixed_cent_grid)
                && (!self.wvm_proven_post_rejections || self.wvm_safe_order_salt)
                && (!self.wvm_presign_slots || self.wvm_proven_post_rejections),
            "incompatible WVM order encoding configuration",
        )?;
        pm_feeds::LifecycleClient::with_proxy(
            &self.gamma_origin,
            &self.data_origin,
            self.lifecycle_proxy.as_deref(),
        )?;
        let p = super::lifecycle::Policy {
            version: if self.wvm_presign_slots {
                super::lifecycle::WVM_PRESIGN_VERSION
            } else if self.wvm_proven_post_rejections {
                super::lifecycle::WVM_POST_REJECTION_VERSION
            } else if self.wvm_safe_order_salt {
                super::lifecycle::WVM_SAFE_SALT_VERSION
            } else if self.btc5_fixed_cent_grid {
                3
            } else {
                2
            },
            symbols: symbols
                .iter()
                .map(|s| match s {
                    pm_feeds::ReferenceSymbol::Btc => super::config::Symbol::Btc,
                    pm_feeds::ReferenceSymbol::Eth => super::config::Symbol::Eth,
                })
                .collect(),
            gamma_origin: self.gamma_origin.clone(),
            data_origin: self.data_origin.clone(),
            book_provider: self
                .source([3; 32])
                .binding(pm_types::InstrumentId::from_decimal_str("1")?)?
                .provider,
            quote_delay_s: self.quote_delay_s,
            quote_cutoff_s: self.quote_cutoff_s,
            settlement_delay_ms: self.settlement_delay_ms,
            btc5_trial_start_s: self.btc5_trial_start_s,
            dual_mm_btc5: self.dual_mm_btc5.clone(),
            wvm_btc5: self.wvm_btc5.clone(),
        };
        p.check()?;
        Ok(p)
    }
}
