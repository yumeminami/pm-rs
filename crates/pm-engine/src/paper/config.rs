//! Strict unsigned inputs. No identity, credentials or live transport in this mode.
use crate::{require, Error, Result};
use pm_types::{
    BuyBudget, InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, UnixSeconds,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    Conservative,
    Optimistic,
}
impl Model {
    pub fn matcher(self) -> pm_oms::sim::Model {
        match self {
            Self::Conservative => pm_oms::sim::Model::Conservative,
            Self::Optimistic => pm_oms::sim::Model::Optimistic,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub paper_version: u8,
    pub parser_version: u8,
    pub token: String,
    pub source: pm_feeds::StreamConfig,
    pub model: Model,
    pub cash_micros: i64,
    pub shares_micros: i64,
    pub tick_pips: u32,
    pub market_end_ms: u64,
    pub book_max_age_ms: u64,
    pub submit_latency_ms: u64,
    pub cancel_latency_ms: u64,
    pub settlement_delay_ms: u64,
    pub maker_fee_bps: u32,
    pub taker_fee_bps: u32,
    pub late_window_ms: u64,
    pub profitable_rollback_bps: u32,
    pub unprofitable_rollback_bps: u32,
    pub seed: u64,
}
impl Config {
    pub fn binding(&self) -> Result<pm_feeds::BookBinding> {
        require(
            self.token.len() <= 78 && !self.token.starts_with('0'),
            "paper token encoding",
        )?;
        require(
            self.paper_version == 1 && self.parser_version == 2,
            "paper schema",
        )?;
        require(
            self.cash_micros >= 0 && self.shares_micros >= 0,
            "paper opening balances",
        )?;
        require([1, 10, 100, 1000].contains(&self.tick_pips), "paper tick")?;
        require(
            self.market_end_ms > 0
                && (1..=60_000).contains(&self.book_max_age_ms)
                && self.submit_latency_ms <= 60_000
                && self.cancel_latency_ms <= 60_000
                && self.settlement_delay_ms <= 86_400_000
                && self.late_window_ms <= 86_400_000,
            "paper timing bounds",
        )?;
        require(
            [
                self.maker_fee_bps,
                self.taker_fee_bps,
                self.profitable_rollback_bps,
                self.unprofitable_rollback_bps,
            ]
            .iter()
            .all(|n| *n <= 10_000),
            "paper rate bounds",
        )?;
        let mut binding = self
            .source
            .binding(InstrumentId::from_decimal_str(&self.token)?)?;
        binding.version = self.parser_version;
        Ok(binding)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderInput {
    pub id: u64,
    pub token: String,
    pub side: String,
    pub price: String,
    pub size: Option<String>,
    pub cash_budget: Option<String>,
    pub kind: String,
    pub expiration: u64,
    pub post_only: bool,
}
impl OrderInput {
    pub fn intent(&self, config: &Config, tick: u32) -> Result<Intent> {
        Ok(self.submission(config, tick)?.intent())
    }
    pub fn submission(&self, config: &Config, tick: u32) -> Result<pm_oms::Submission> {
        // Retained orders must stay small enough for the bounded INFO response;
        // the shared decimal parser intentionally accepts redundant zeroes.
        require(
            self.price.len() <= 40
                && self.size.as_ref().is_none_or(|v| v.len() <= 40)
                && self.cash_budget.as_ref().is_none_or(|v| v.len() <= 40),
            "paper decimal length",
        )?;
        require(self.token == config.token, "paper token")?;
        let id = IntentId::new(self.id)?;
        let token = InstrumentId::from_decimal_str(&self.token)?;
        let side = match self.side.as_str() {
            "BUY" => Side::Buy,
            "SELL" => Side::Sell,
            _ => return Err(Error::Invalid("paper side")),
        };
        let price = Price::from_decimal_str(&self.price)?;
        let tick = Price::new(tick);
        pm_types::price_on_market_tick(price, tick)?;
        let kind = match self.kind.as_str() {
            "GTD" => OrderType::Gtd,
            "GTC" => OrderType::Gtc,
            "FAK" => OrderType::Fak,
            "FOK" => OrderType::Fok,
            _ => return Err(Error::Invalid("paper kind")),
        };
        let intent = match (&self.size, &self.cash_budget) {
            (Some(size), None) => Intent::new(
                id,
                token,
                side,
                price,
                Qty::from_decimal_str(size)?,
                kind,
                UnixSeconds::new(self.expiration),
            )?,
            (None, Some(cash)) => {
                require(
                    side == Side::Buy && self.expiration == 0,
                    "paper budget BUY",
                )?;
                Intent::buy_budget(
                    id,
                    token,
                    BuyBudget::new(Micros::from_decimal_str(cash)?, price, tick)?,
                    kind,
                )?
            }
            _ => return Err(Error::Invalid("paper exactly one amount")),
        };
        pm_oms::Submission::new(intent, self.post_only)
            .map_err(|_| Error::Invalid("paper post-only requires GTC or GTD"))
    }
}
