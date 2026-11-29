//! Explicit cash risk / nominal share-target contract for authenticated V3 BUYs.
//! Fee derivation and persistence: docs/AUTOMATION_BUDGET_TAKER.md.
use super::{config::Symbol, cost};
use crate::{require, Error, Result};
use pm_types::{BuyBudget, Micros, Price};
use serde::{Deserialize, Serialize};

const SCALE: i128 = 1_000_000_000_000;
pub const CUSHION: i64 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareLimits {
    NominalTargets,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub version: u8,
    pub share_limits: ShareLimits,
    pub btc_cash_cap_micros: i64,
    pub eth_cash_cap_micros: i64,
    pub fee_rate_bound_ppt: i64,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub cash_cap: i64,
    pub fee_rate_bound: i64,
}
pub struct Plan {
    pub budget: BuyBudget,
    #[cfg(feature = "auto-strategy")]
    pub fee_cap: i64,
    pub hold: i64,
}
impl Profile {
    pub fn check(&self) -> Result<()> {
        require(self.version == 1, "automatic budget profile version")?;
        require(
            (0..=1_000_000_000_000).contains(&self.fee_rate_bound_ppt)
                && [self.btc_cash_cap_micros, self.eth_cash_cap_micros]
                    .iter()
                    .all(|n| *n >= 0 && n % 10_000 == 0)
                && self.btc_cash_cap_micros.max(self.eth_cash_cap_micros) > 0,
            "automatic budget profile bounds",
        )
    }
    pub fn limits(&self, symbol: Symbol) -> Option<Limits> {
        let cash_cap = match symbol {
            Symbol::Btc => self.btc_cash_cap_micros,
            Symbol::Eth => self.eth_cash_cap_micros,
        };
        (cash_cap > 0).then_some(Limits {
            cash_cap,
            fee_rate_bound: self.fee_rate_bound_ppt,
        })
    }
}
impl Limits {
    pub fn affordable(self, available: i64, pips: u32) -> Result<i64> {
        require((1..10_000).contains(&pips), "automatic budget price")?;
        let free = available.saturating_sub(CUSHION).max(0);
        let denominator = SCALE
            .checked_add(i128::from(self.fee_rate_bound))
            .ok_or(Error::Invalid("automatic budget rate"))?;
        let cash = i128::from(free)
            .checked_mul(SCALE)
            .and_then(|n| n.checked_div(denominator))
            .ok_or(Error::Invalid("automatic budget funding"))?
            .min(i128::from(self.cash_cap));
        let qty = cash
            .checked_mul(10_000)
            .and_then(|n| n.checked_div(i128::from(pips)))
            .ok_or(Error::Invalid("automatic budget quantity"))?;
        i64::try_from(qty.min(i128::from(i64::MAX)))
            .map_err(|_| Error::Invalid("automatic budget quantity"))
    }
    pub fn plan(self, qty: i64, pips: u32, tick: u32, minimum: i64) -> Result<Option<Plan>> {
        require(qty > 0, "automatic budget target")?;
        // Floor a policy-derived amount, never round an operator's raw cash input.
        let amount = i128::from(qty)
            .checked_mul(i128::from(pips))
            .and_then(|n| n.checked_div(100_000_000))
            .and_then(|n| n.checked_mul(10_000))
            .ok_or(Error::Invalid("automatic budget cash"))?;
        let cash = i64::try_from(amount).map_err(|_| Error::Invalid("automatic budget cash"))?;
        if cash == 0 || cash > self.cash_cap {
            return Ok(None);
        }
        let budget = match BuyBudget::new(Micros::new(cash), Price::new(pips), Price::new(tick)) {
            Ok(b) if b.minimum_shares().micros() >= minimum => b,
            _ => return Ok(None),
        };
        let fee_cap = cost(cash, self.fee_rate_bound)?
            .checked_add(CUSHION)
            .ok_or(Error::Invalid("automatic budget fee"))?;
        let hold = cash
            .checked_add(fee_cap)
            .ok_or(Error::Invalid("automatic budget hold"))?;
        Ok(Some(Plan {
            budget,
            #[cfg(feature = "auto-strategy")]
            fee_cap,
            hold,
        }))
    }
}
