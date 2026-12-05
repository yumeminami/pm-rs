//! Validate the full program config before opening state. Unknown fields and
//! unsupported endpoints fail closed. Rejected: free-form client configuration.
use crate::invalid;
use pm_strategy::strategies::IDS;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    pub b0_micros: i64,
    pub latency_ms: u64,
    pub assets: Vec<String>,
    pub fee_rate_ppm: Fees,
    pub ws_endpoint: String,
    pub gamma_origin: String,
    pub data_origin: String,
    #[serde(default = "binance_origin")]
    pub binance_origin: String,
    pub cards_dir: PathBuf,
    pub registry_path: PathBuf,
    pub strategies: Vec<Entry>,
    pub budgets: Budgets,
    #[serde(default)]
    pub replay_only: bool,
    #[serde(default)]
    pub shadows: Shadows,
}

fn binance_origin() -> String {
    "https://data-api.binance.vision".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fees {
    pub btc: u32,
    pub eth: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
fn enabled() -> bool {
    true
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Shadows {
    pub l500: bool,
    pub l2000: bool,
    pub depth50: bool,
    pub maker_optimistic: bool,
    pub maker_queue150: bool,
    pub maker_l2000: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budgets {
    pub min_free_bytes: u64,
    pub account_journal_cap_bytes: u64,
    pub heartbeat_cap_bytes: u64,
    pub segment_bytes: u64,
    pub max_rss_bytes: u64,
    pub disk_check_ms: u64,
    pub summary_ms: u64,
    pub journal_fsync_ms: u64,
}

impl Config {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        let config: Self = serde_json::from_slice(bytes)?;
        config.validate()?;
        Ok(config)
    }

    pub fn read(path: &Path) -> io::Result<(Self, String)> {
        let bytes = fs::read(path)?;
        let mut config = Self::parse(&bytes)?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        config.cards_dir = base.join(&config.cards_dir);
        config.registry_path = base.join(&config.registry_path);
        let digest = bytes.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
        Ok((config, format!("{digest:016x}")))
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != 1
            || self.b0_micros != 10_000_000_000
            || ![500, 1000, 2000].contains(&self.latency_ms)
            || self.fee_rate_ppm.btc != 50_000
            || self.fee_rate_ppm.eth != 10_000
        {
            return Err(invalid("unsupported version, equity, latency or fees"));
        }
        let assets: BTreeSet<_> = self.assets.iter().map(String::as_str).collect();
        if assets.is_empty()
            || assets.len() != self.assets.len()
            || assets.iter().any(|asset| !["btc", "eth"].contains(asset))
        {
            return Err(invalid("invalid asset list"));
        }
        if self.ws_endpoint != "wss://ws-subscriptions-clob.polymarket.com/ws/market"
            || self.gamma_origin != "https://gamma-api.polymarket.com"
            || self.data_origin != "https://data-api.polymarket.com"
            || !["https://api.binance.com", "https://data-api.binance.vision"]
                .contains(&self.binance_origin.as_str())
        {
            return Err(invalid("unsupported public endpoint"));
        }
        let mut ids = BTreeSet::new();
        for entry in &self.strategies {
            if !IDS.contains(&entry.id.as_str()) || !ids.insert(&entry.id) {
                return Err(invalid(format!(
                    "unknown or duplicate strategy {}",
                    entry.id
                )));
            }
        }
        let b = &self.budgets;
        if b.min_free_bytes == 0 && !self.replay_only {
            return Err(invalid("zero disk floor requires replay_only"));
        }
        if self.cards_dir.as_os_str().is_empty()
            || self.registry_path.as_os_str().is_empty()
            || !self.strategies.iter().any(|entry| entry.enabled)
            || [
                b.segment_bytes,
                b.account_journal_cap_bytes,
                b.heartbeat_cap_bytes,
                b.max_rss_bytes,
                b.disk_check_ms,
                b.summary_ms,
                b.journal_fsync_ms,
            ]
            .contains(&0)
        {
            return Err(invalid(
                "invalid budgets, card paths or empty enabled roster",
            ));
        }
        Ok(())
    }
}
