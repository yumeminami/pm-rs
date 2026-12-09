//! Explicit experiment parameters and fixed market identities; no credential input.
//! Reject aliasing tokens and unbounded windows before constructing an account.
use crate::{require, Result};
use pm_oms::strategy as s;
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Symbol {
    Btc,
    Eth,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Leg {
    Up,
    Down,
}
impl Leg {
    pub fn outcome(self) -> s::Outcome {
        match self {
            Self::Up => s::Outcome::Up,
            Self::Down => s::Outcome::Down,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Market {
    pub id: u64,
    pub symbol: Symbol,
    pub start_s: u64,
    pub quote_start_s: u64,
    pub quote_end_s: u64,
    pub up: String,
    pub down: String,
    pub tick_pips: u32,
    pub min_qty_micros: i64,
}
impl Market {
    pub fn token(&self, leg: Leg) -> Result<InstrumentId> {
        Ok(InstrumentId::from_decimal_str(match leg {
            Leg::Up => &self.up,
            Leg::Down => &self.down,
        })?)
    }
    pub fn quoting(&self, now: u64) -> bool {
        now / 1000 >= self.quote_start_s && now / 1000 < self.quote_end_s
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    pub shrink_ppt: i64,
    pub delta_ppt: i64,
    pub maker_edge_ppt: i64,
    pub taker_edge_ppt: i64,
    pub fee_rate_ppt: i64,
    pub base_qty_micros: i64,
    pub market_net_micros: i64,
    pub market_cost_micros: i64,
    pub total_net_micros: i64,
    pub total_cost_micros: i64,
}
impl Params {
    pub fn check(&self) -> Result<()> {
        let p = self;
        require(
            [
                p.shrink_ppt,
                p.delta_ppt,
                p.maker_edge_ppt,
                p.taker_edge_ppt,
                p.fee_rate_ppt,
            ]
            .iter()
            .all(|v| (0..=1_000_000_000_000).contains(v)),
            "paired parameter rate",
        )?;
        require(
            [
                p.base_qty_micros,
                p.market_net_micros,
                p.market_cost_micros,
                p.total_net_micros,
                p.total_cost_micros,
            ]
            .iter()
            .all(|n| *n > 0),
            "paired parameter amount",
        )?;
        Ok(())
    }
    pub fn limits(&self) -> s::Limits {
        s::Limits {
            market_net_micros: self.market_net_micros,
            market_cost_micros: self.market_cost_micros,
            total_net_micros: self.total_net_micros,
            total_cost_micros: self.total_cost_micros,
        }
    }
    pub fn maker(&self) -> s::MakerParams {
        s::MakerParams {
            delta_ppt: self.delta_ppt,
            min_edge_ppt: self.maker_edge_ppt,
            base_qty_micros: self.base_qty_micros,
            limits: self.limits(),
        }
    }
    pub fn taker(&self) -> s::TakerParams {
        s::TakerParams {
            fee_rate_ppt: self.fee_rate_ppt,
            min_edge_ppt: self.taker_edge_ppt,
            base_qty_micros: self.base_qty_micros,
            limits: self.limits(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub paired_version: u8,
    pub policy: String,
    pub parameter_ref: String,
    pub cash_micros: i64,
    pub optimistic: bool,
    pub markets: Vec<Market>,
    pub params: Params,
}
impl Config {
    pub fn check(&self) -> Result<()> {
        self.check_policy(self.policy == "r4-local-fixed-v1")
    }
    #[cfg(feature = "auto-strategy")]
    pub(crate) fn wvm_btc5(&self) -> bool {
        self.policy == "wvm-btc5-v1"
    }
    #[cfg(feature = "auto-strategy")]
    pub(crate) fn check_automation(&self) -> Result<()> {
        if self.wvm_btc5() {
            self.check_policy(
                !self.optimistic
                    && self.markets.iter().all(|m| m.symbol == Symbol::Btc)
                    && self.params.fee_rate_ppt % 1_000_000 == 0,
            )
        } else {
            self.check()
        }
    }
    fn check_policy(&self, allowed: bool) -> Result<()> {
        require(self.paired_version == 1 && allowed, "paired schema/policy")?;
        require(
            !self.parameter_ref.is_empty()
                && self.parameter_ref.len() <= 128
                && self.parameter_ref.bytes().all(|b| b.is_ascii_graphic()),
            "paired parameter reference",
        )?;
        require(
            self.cash_micros > 0 && self.markets.len() <= 128,
            "paired account bounds",
        )?;
        self.params.check()?;
        let mut ids = BTreeSet::new();
        let mut tokens = BTreeSet::new();
        for m in &self.markets {
            require(m.id > 0 && ids.insert(m.id), "paired market identity")?;
            require(
                m.start_s > 0
                    && m.quote_start_s >= m.start_s
                    && m.quote_start_s < m.quote_end_s
                    && m.quote_end_s <= super::add(m.start_s, 300)?
                    && m.quote_end_s.checked_mul(1000).is_some(),
                "paired market window",
            )?;
            require(
                [1, 10, 100, 1000].contains(&m.tick_pips)
                    && m.min_qty_micros > 0
                    && m.min_qty_micros % 10_000 == 0,
                "paired placement grid",
            )?;
            for leg in [Leg::Up, Leg::Down] {
                let raw = if leg == Leg::Up { &m.up } else { &m.down };
                require(
                    raw.len() <= 78 && !raw.starts_with('0') && tokens.insert(m.token(leg)?),
                    "paired token identity",
                )?;
            }
        }
        Ok(())
    }
}
