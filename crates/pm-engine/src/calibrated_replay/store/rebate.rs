//! Simulated Paper fee credits. UTC rollover credits previous earned dollars
//! once and keeps the prior 30 days of weighted volume for tier calculation.
use super::{money, UTC_DAY_MS};
use crate::{calibrated_replay::ceil, require, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const USD: i64 = 1_000_000;
const MAKER: [(i64, i64); 4] = [
    (200_000, 300),
    (1_000_000, 700),
    (4_000_000, 1_000),
    (10_000_000, 1_500),
];
const TAKER: [(i64, i64); 5] = [
    (200_000, 1_000),
    (1_000_000, 2_500),
    (4_000_000, 4_000),
    (10_000_000, 5_000),
    (75_000_000, 6_000),
];

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Day {
    weighted_micros: i64,
    earned_micros: i64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RoleLedger {
    days: BTreeMap<u64, Day>,
    earlier_earned_micros: i64,
    credited_micros: i64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rebates {
    pub(super) day: u64,
    maker: RoleLedger,
    taker: RoleLedger,
}

#[derive(Serialize)]
pub(super) struct Credit {
    pub(super) amount_micros: i64,
    pub(super) role: &'static str,
    pub(super) day: u64,
}

impl RoleLedger {
    fn old_income(&self, day: u64) -> Result<i64> {
        self.days
            .range(..day)
            .try_fold(self.earlier_earned_micros, |sum, (_, row)| {
                money(sum.checked_add(row.earned_micros))
            })
    }

    fn check(&self, day: u64) -> Result<()> {
        require(
            self.earlier_earned_micros >= 0
                && self.credited_micros >= 0
                && self.credited_micros <= self.old_income(day)?
                && self.days.iter().all(|(stamp, row)| {
                    *stamp <= day && row.earned_micros >= 0 && row.weighted_micros >= 0
                }),
            "paper rebate opening",
        )
    }

    fn roll(&mut self, day: u64) -> Result<i64> {
        let due = money(self.old_income(day)?.checked_sub(self.credited_micros))?;
        let cutoff = day.saturating_sub(30);
        self.earlier_earned_micros = self.old_income(cutoff)?;
        self.days = self.days.split_off(&cutoff);
        if due >= USD {
            self.credited_micros = money(self.credited_micros.checked_add(due))?;
            return Ok(due);
        }
        Ok(0)
    }

    fn add_fill(
        &mut self,
        day: u64,
        weighted: i64,
        basis: i64,
        tiers: &[(i64, i64)],
    ) -> Result<i64> {
        let volume = self
            .days
            .range(day.saturating_sub(30)..day)
            .try_fold(0i64, |sum, (_, row)| {
                money(sum.checked_add(row.weighted_micros))
            })?;
        let bps = tiers
            .iter()
            .filter(|(cutoff, _)| volume >= cutoff.saturating_mul(USD))
            .map(|(_, rate)| *rate)
            .max()
            .unwrap_or_default();
        let earned = basis
            .checked_mul(bps)
            .and_then(|points| points.checked_div(10_000))
            .ok_or(Error::Invalid("paper rebate amount"))?;
        let row = self.days.entry(day).or_default();
        row.weighted_micros = money(row.weighted_micros.checked_add(weighted))?;
        row.earned_micros = money(row.earned_micros.checked_add(earned))?;
        Ok(earned)
    }
}

impl Rebates {
    pub(super) fn check(&self) -> Result<()> {
        self.maker.check(self.day)?;
        self.taker.check(self.day)
    }

    #[cfg(all(unix, feature = "strategy"))]
    pub(super) fn credits_total(&self) -> Result<i64> {
        money(
            self.maker
                .credited_micros
                .checked_add(self.taker.credited_micros),
        )
    }

    pub(super) fn roll(&mut self, at: u64) -> Result<Vec<Credit>> {
        let day = at.checked_div(UTC_DAY_MS).unwrap_or_default();
        require(day >= self.day, "paper rebate clock moved backward")?;
        if day == self.day {
            return Ok(Vec::new());
        }
        self.day = day;
        let mut credits = Vec::new();
        for (role, book) in [("maker", &mut self.maker), ("taker", &mut self.taker)] {
            let amount = book.roll(day)?;
            if amount > 0 {
                credits.push(Credit {
                    amount_micros: amount,
                    role,
                    day,
                });
            }
        }
        Ok(credits)
    }

    pub(super) fn fill(
        &mut self,
        maker: bool,
        quantity: i64,
        price_pips: u32,
        fee_rate_ppm: u32,
        charged: i64,
    ) -> Result<i64> {
        let p = i128::from(price_pips);
        let product = i128::from(quantity)
            .checked_mul(p)
            .and_then(|v| v.checked_mul(10_000i128.saturating_sub(p)))
            .ok_or(Error::Invalid("paper rebate weighted volume"))?;
        let weighted = i64::try_from(product.checked_div(100_000_000).unwrap_or_default())
            .map_err(|_| Error::Invalid("paper rebate weighted volume range"))?;
        if maker {
            let numerator = product
                .checked_mul(fee_rate_ppm.into())
                .ok_or(Error::Invalid("paper rebate base"))?;
            let base = ceil(numerator, 100_000_000_000_000)?;
            self.maker
                .add_fill(self.day, if base > 0 { weighted } else { 0 }, base, &MAKER)
        } else {
            self.taker.add_fill(
                self.day,
                if charged > 0 { weighted } else { 0 },
                charged,
                &TAKER,
            )
        }
    }
}
