//! Explicit model fees/finality over the shared execution ledger. Never venue evidence.
use super::{add, state::State};
use crate::{require, Error, Result};
use pm_ledger::{Evidence, Execution, ExecutionKey, Settlement};
use pm_types::{InstrumentId, Intent, IntentId, Micros, Qty, Side};
use serde::Serialize;
fn plus(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("paper money overflow"))
}
fn minus(a: i64, b: i64) -> Result<i64> {
    a.checked_sub(b)
        .ok_or(Error::Invalid("paper money overflow"))
}
fn fee(cash: i64, bps: u32) -> Result<i64> {
    let n = i128::from(cash)
        .checked_mul(i128::from(bps))
        .and_then(|n| n.checked_add(9999))
        .ok_or(Error::Invalid("paper fee overflow"))?;
    i64::try_from(n / 10_000).map_err(|_| Error::Invalid("paper fee range"))
}
#[derive(Clone, Serialize)]
pub struct ExecutionRow {
    pub id: u64,
    pub order: u64,
    pub buy: bool,
    pub price_pips: u32,
    pub shares: i64,
    pub cash: i64,
    pub fee: i64,
    pub maker: bool,
    pub at_ms: u64,
    pub due_ms: u64,
    pub late: bool,
    pub draw_bps: u32,
    pub status: String,
}
impl ExecutionRow {
    fn key(&self) -> Result<ExecutionKey> {
        Ok(ExecutionKey::new(
            IntentId::new(self.order)?,
            format!("paper:{}", self.id).as_bytes(),
        )?)
    }
    fn execution(&self) -> Result<Execution> {
        Ok(Execution::new(
            if self.buy { Side::Buy } else { Side::Sell },
            Micros::new(self.cash),
            Qty::new(self.shares)?,
            Micros::new(self.fee),
            Micros::new(0),
        )?)
    }
}
impl State {
    pub fn execution_ledger(&self) -> Result<pm_ledger::SettlementLedger> {
        Ok(self
            .ledger
            .ledger(InstrumentId::from_decimal_str(&self.config.token)?)?)
    }
    pub fn cash_cap(&self, intent: &Intent) -> Result<i64> {
        let gross = match pm_risk::requirement(intent)? {
            pm_risk::Hold::Cash(cash) => cash.micros(),
            _ => return Ok(0),
        };
        // At most 4096 executions. Per-fill ceil costs <1 extra cash micro.
        // Budget orders already cap actual gross spending, so need no cushion.
        let gross = plus(gross, if intent.budget().is_some() { 0 } else { 4096 })?;
        plus(
            plus(
                gross,
                fee(
                    gross,
                    self.config.maker_fee_bps.max(self.config.taker_fee_bps),
                )?,
            )?,
            2,
        )
    }
    pub fn holds(&self) -> Result<(i64, i64)> {
        let mut cash = 0;
        let mut shares = 0;
        for o in self.orders.values() {
            match o.core.risk().hold(pm_risk::Discovery::default())? {
                pm_risk::Hold::Cash(n) => cash = plus(cash, n.micros())?,
                pm_risk::Hold::Shares(n) => shares = plus(shares, n.map_or(0, Qty::micros))?,
            }
        }
        Ok((cash, shares))
    }
    pub fn funds(&self, intent: &Intent, cap: i64) -> Result<bool> {
        let (cash, shares) = self.holds()?;
        Ok(match intent.side() {
            Side::Buy => plus(cash, cap)? <= self.execution_ledger()?.available_cash()?.micros(),
            Side::Sell => {
                plus(shares, intent.signed_shares().micros())?
                    <= self.execution_ledger()?.available_shares()?.micros()
            }
        })
    }
    pub fn book_fills(&mut self, fills: Vec<pm_oms::sim::Fill>) -> Result<()> {
        let instrument = InstrumentId::from_decimal_str(&self.config.token)?;
        require(
            self.executions
                .len()
                .checked_add(fills.len())
                .is_some_and(|n| n <= 4096),
            "paper execution capacity",
        )?;
        for fill in fills {
            let o = self
                .orders
                .get_mut(&fill.id.get())
                .ok_or(Error::Invalid("paper fill order"))?;
            let basis = if fill.maker {
                &mut o.maker_basis
            } else {
                &mut o.taker_basis
            };
            let bps = if fill.maker {
                self.config.maker_fee_bps
            } else {
                self.config.taker_fee_bps
            };
            let old_fee = fee(*basis, bps)?;
            *basis = plus(*basis, fill.cash)?;
            let charged = minus(fee(*basis, bps)?, old_fee)?;
            // Fee bases are execution-model inputs; validate their aggregate reporting bound.
            plus(o.maker_basis, o.taker_basis)?;
            let id = u64::try_from(self.executions.len())
                .map_err(|_| Error::Invalid("paper fill count"))?;
            let id = add(id, 1)?;
            // A reproducible model draw, not a random source or security primitive.
            let mut bytes = b"paper-draw-1".to_vec();
            bytes.extend(self.config.seed.to_le_bytes());
            bytes.extend(id.to_le_bytes());
            let hash = pm_codec::sha256(&bytes);
            let word: [u8; 8] = hash
                .get(..8)
                .ok_or(Error::Invalid("paper draw"))?
                .try_into()
                .map_err(|_| Error::Invalid("paper draw"))?;
            let draw_bps = u32::try_from(u64::from_le_bytes(word) % 10_000)
                .map_err(|_| Error::Invalid("paper draw"))?;
            let mut row = ExecutionRow {
                id,
                order: fill.id.get(),
                buy: o.input.side == "BUY",
                price_pips: fill.price.pips(),
                shares: fill.shares,
                cash: fill.cash,
                fee: charged,
                maker: fill.maker,
                at_ms: self.now,
                due_ms: add(self.now, self.config.settlement_delay_ms)?,
                late: self.now
                    >= self
                        .config
                        .market_end_ms
                        .saturating_sub(self.config.late_window_ms),
                draw_bps,
                status: "provisional".into(),
            };
            // Direct denotes authority of this explicitly simulated model only.
            let change = self.ledger.projected(
                instrument,
                row.key()?,
                row.execution()?,
                Settlement::Provisional,
                Evidence::Direct,
            )?;
            let core = o.core.projected(change)?;
            require(core.risk().within_ceiling()?, "paper reserve exhausted")?;
            self.ledger.observe_change(
                instrument,
                row.key()?,
                row.execution()?,
                Settlement::Provisional,
                Evidence::Direct,
            )?;
            o.core = core;
            row.status = settlement_name(change)?.into();
            self.executions.push(row);
        }
        Ok(())
    }
    pub fn settle(&mut self) -> Result<()> {
        let instrument = InstrumentId::from_decimal_str(&self.config.token)?;
        let mut canceled = Vec::new();
        for row in &mut self.executions {
            if row.status != "provisional" || row.due_ms > self.now {
                continue;
            }
            let reversed = if row.late {
                let Some((payout, _)) = &self.resolution else {
                    continue;
                };
                let value = i128::from(row.shares)
                    .checked_mul(i128::from(*payout))
                    .ok_or(Error::Invalid("paper outcome overflow"))?
                    / 10_000;
                let cost = i128::from(row.cash);
                let fees = i128::from(row.fee);
                let profit = if row.buy {
                    value.checked_sub(cost).and_then(|v| v.checked_sub(fees))
                } else {
                    cost.checked_sub(fees).and_then(|v| v.checked_sub(value))
                }
                .ok_or(Error::Invalid("paper profit overflow"))?;
                row.draw_bps
                    < if profit > 0 {
                        self.config.profitable_rollback_bps
                    } else {
                        self.config.unprofitable_rollback_bps
                    }
            } else {
                false
            };
            let status = if reversed {
                Settlement::Reversed
            } else {
                Settlement::Final
            };
            let change = self.ledger.observe_change(
                instrument,
                row.key()?,
                row.execution()?,
                status,
                Evidence::Direct,
            )?;
            self.orders
                .get_mut(&row.order)
                .ok_or(Error::Invalid("paper settlement order"))?
                .core
                .observe_execution(change)?;
            row.status = settlement_name(change)?.into();
            if change.reversed() {
                canceled.push(row.order);
            }
        }
        for id in canceled {
            self.cancel_now(id, "execution-reversed")?;
        }
        Ok(())
    }
    pub fn balances(&self) -> Result<serde_json::Value> {
        let l = self.execution_ledger()?;
        let (cash, shares) = self.holds()?;
        Ok(
            serde_json::json!({"exposure_cash":l.cash()?.micros(),"exposure_shares":l.inventory()?.micros(),
            "settled_cash":l.settled_cash().micros(),"settled_shares":l.settled_shares().micros(),
            "available_cash":minus(l.available_cash()?.micros(),cash)?,"available_shares":minus(l.available_shares()?.micros(),shares)?,
            "reserved_cash":cash,"reserved_shares":shares,"cash_fees":l.cash_fees().micros()}),
        )
    }
}
fn settlement_name(change: pm_ledger::ExecutionChange) -> Result<&'static str> {
    match change.state() {
        Some(Settlement::Provisional) => Ok("provisional"),
        Some(Settlement::Final) => Ok("final"),
        Some(Settlement::Reversed) => Ok("reversed"),
        None => Err(Error::Invalid("missing paper execution state")),
    }
}
