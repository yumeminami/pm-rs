//! Versioned capture records, public bindings and bounded acquisition policy.
use crate::{require, Result};
use pm_feeds::{
    BookBinding, LifecycleReply, MarketData, ReferenceFact, ReferenceSymbol, StreamEvent,
};
use serde::{Deserialize, Serialize};

pub const RUN_ID: u32 = 0x504d5243;
pub const KIND: u16 = 260;
pub const MAX_BATCH_RECORDS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    BooksOnly,
    Chainlink,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u8,
    pub mode: Mode,
    pub symbols: Vec<ReferenceSymbol>,
    pub gamma_origin: String,
    pub market_endpoint: String,
    pub reference_endpoint: Option<String>,
    pub market_proxy: Option<String>,
    pub lifecycle_proxy: Option<String>,
    pub reference_proxy: Option<String>,
    pub duration_seconds: u64,
    pub max_bytes: u64,
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        require(self.version == 1, "config version")?;
        pm_feeds::ReferenceTracker::new(&self.symbols).map_err(|_| "config symbols")?;
        require(
            (1..=86_400).contains(&self.duration_seconds),
            "duration bound",
        )?;
        require(
            (16 * 1024 * 1024..=8 * 1024 * 1024 * 1024).contains(&self.max_bytes),
            "disk bound",
        )?;
        require(
            self.gamma_origin.len() <= 512
                && self.market_endpoint.len() <= 512
                && self
                    .reference_endpoint
                    .as_ref()
                    .is_none_or(|s| s.len() <= 512),
            "source length",
        )?;
        require(
            (self.mode == Mode::Chainlink) == self.reference_endpoint.is_some(),
            "reference mode/endpoint",
        )?;
        require(
            self.mode == Mode::Chainlink || self.reference_proxy.is_none(),
            "reference proxy without reference",
        )?;
        pm_feeds::LifecycleClient::with_proxy(
            &self.gamma_origin,
            "https://data-api.polymarket.com",
            self.lifecycle_proxy.as_deref(),
        )?;
        self.bindings()?;
        Ok(())
    }
    pub fn bindings(&self) -> Result<([u8; 32], Option<[u8; 32]>)> {
        let source = pm_feeds::StreamConfig {
            version: 1,
            endpoint: self.market_endpoint.clone(),
            condition_id: format!("0x{}", hex::encode([1; 32])),
            proxy: self.market_proxy.clone(),
        };
        let book = source
            .binding(pm_types::InstrumentId::new([1; 32]).map_err(|_| "probe instrument")?)?
            .provider;
        let reference = self
            .reference_endpoint
            .as_ref()
            .map(|endpoint| {
                pm_feeds::ReferenceConfig {
                    version: 1,
                    endpoint: endpoint.clone(),
                    symbols: self.symbols.clone(),
                    proxy: self.reference_proxy.clone(),
                }
                .binding()
            })
            .transpose()?;
        Ok((book, reference))
    }
    #[cfg(any(feature = "capture", test))]
    pub fn public(&self, book_provider: [u8; 32], reference_binding: Option<[u8; 32]>) -> Sources {
        Sources {
            mode: self.mode,
            symbols: self.symbols.clone(),
            gamma_origin: self.gamma_origin.clone(),
            market_endpoint: self.market_endpoint.clone(),
            reference_endpoint: self.reference_endpoint.clone(),
            book_provider,
            book_backpressure_wait_ms: 500,
            reference_binding,
            duration_seconds: self.duration_seconds,
            max_bytes: self.max_bytes,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    pub mode: Mode,
    pub symbols: Vec<ReferenceSymbol>,
    pub gamma_origin: String,
    pub market_endpoint: String,
    pub reference_endpoint: Option<String>,
    pub book_provider: [u8; 32],
    #[serde(default, skip_serializing_if = "is_zero")]
    pub book_backpressure_wait_ms: u64,
    pub reference_binding: Option<[u8; 32]>,
    pub duration_seconds: u64,
    pub max_bytes: u64,
}
fn is_zero(value: &u64) -> bool {
    *value == 0
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub ordinal: u64,
    pub observed_ns: u64,
    pub observed_mono_ns: u64,
    pub record: Record,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Record {
    Start {
        version: u8,
        sources: Sources,
    },
    Discovery {
        received_ns: u64,
        received_mono_ns: u64,
        reply: LifecycleReply,
    },
    MarketOpen {
        market: Box<MarketData>,
        bindings: [BookBinding; 2],
    },
    Book {
        slug: String,
        outcome: u8,
        received_mono_ns: u64,
        event: StreamEvent,
    },
    MarketClose {
        slug: String,
    },
    Reference {
        generation: u64,
        sequence: u64,
        received_ns: u64,
        received_mono_ns: u64,
        fact: ReferenceFact,
    },
    ReferenceStatus {
        generation: u64,
        online: bool,
        terminal: bool,
        fault: Option<String>,
    },
    End {
        reason: EndReason,
        discarded_deliveries: u64,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    TimeLimit,
    ByteLimit,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub recorder_version: u8,
    pub records: Vec<Entry>,
}

pub fn family(symbol: ReferenceSymbol) -> &'static str {
    match symbol {
        ReferenceSymbol::Btc => "btc",
        ReferenceSymbol::Eth => "eth",
    }
}
/// Prefetch in the last minute; retire active previous markets after five seconds.
#[cfg(any(feature = "capture", test))]
pub fn windows(now_s: u64) -> Result<Vec<u64>> {
    let current = now_s.saturating_sub(now_s % 300);
    let next = current.checked_add(300).ok_or("window overflow")?;
    let mut windows = vec![current];
    if now_s % 300 >= 240 {
        windows.push(next);
    }
    Ok(windows)
}
#[cfg(any(feature = "capture", test))]
pub fn keep_window(start_s: u64, now_s: u64) -> bool {
    start_s <= now_s.saturating_add(300) && now_s < start_s.saturating_add(305)
}
