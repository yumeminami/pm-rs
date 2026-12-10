//! Bounded monetary projections carried across terminal execution retirement.
//! Older balance cuts remain unqualified; no retired debit becomes spendable.
use super::executions::Capsule;
use crate::{balances::Anchor, require, Error, Result};
use pm_reconcile::Amounts;
use pm_types::{InstrumentId, Side};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
struct Asset {
    shares: i64,
    buy_cost: i64,
    sold: bool,
}
#[derive(Clone, Default)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub(crate) struct Totals {
    pub count: u64,
    digest: [u8; 32],
    cash: i64,
    floor: Option<Anchor>,
    assets: BTreeMap<InstrumentId, Asset>,
    cuts: BTreeMap<(InstrumentId, u64, [u8; 32]), Amounts>,
}
fn plus(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("historical execution amount"))
}
impl Totals {
    pub(super) fn asset_view(&self, id: InstrumentId) -> serde_json::Value {
        serde_json::json!(self.assets.get(&id))
    }
    pub(super) fn retire_assets(&mut self, ids: &[InstrumentId]) {
        self.assets.retain(|id, _| !ids.contains(id));
        self.cuts.retain(|(id, _, _), _| !ids.contains(id));
    }
    pub fn view(&self, resident: usize) -> serde_json::Value {
        let assets: Vec<_> = self
            .assets
            .iter()
            .map(|(id, row)| (id.bytes(), row))
            .collect();
        let mut view = serde_json::Map::from_iter([
            ("version".into(), serde_json::json!(1)),
            ("retired".into(), serde_json::json!(self.count)),
            ("resident".into(), serde_json::json!(resident)),
            ("digest".into(), serde_json::json!(self.digest)),
            ("cash_delta".into(), serde_json::json!(self.cash)),
            ("assets".into(), serde_json::json!(assets)),
            (
                "floor".into(),
                serde_json::json!(self.floor.map(|a| (a.height, a.hash))),
            ),
        ]);
        if !self.cuts.is_empty() {
            let cuts: Vec<_> = self
                .cuts
                .iter()
                .map(|((id, height, hash), debt)| {
                    (id.bytes(), height, hash, debt.cash, debt.shares)
                })
                .collect();
            view.insert("authorization_debts".into(), serde_json::json!(cuts));
        }
        serde_json::Value::Object(view)
    }
    pub fn supports(&self, block: pm_venue::BalanceBlock) -> bool {
        self.floor.is_none_or(|a| {
            block.height > a.height || (block.height == a.height && block.hash == a.hash)
        })
    }
    pub(crate) fn retained_height(&self) -> Option<u64> {
        self.floor.map(|cut| cut.height)
    }
    pub fn supports_height(&self, height: u64) -> bool {
        self.floor.is_none_or(|a| height >= a.height)
    }
    pub fn amounts(&self, instrument: InstrumentId) -> Amounts {
        Amounts {
            cash: self.cash,
            shares: self.assets.get(&instrument).map_or(0, |a| a.shares),
        }
    }
    pub fn authorization_debts(
        &self,
        instrument: InstrumentId,
        block: pm_venue::BalanceBlock,
    ) -> Option<Amounts> {
        if self.supports_height(block.height) {
            Some(Amounts { cash: 0, shares: 0 })
        } else {
            self.cuts
                .get(&(instrument, block.height, block.hash))
                .copied()
        }
    }
    pub fn cost(&self, instruments: &[InstrumentId]) -> Result<i64> {
        instruments.iter().try_fold(0, |sum, id| {
            let Some(asset) = self.assets.get(id) else {
                return Ok(sum);
            };
            require(!asset.sold, "automation unexpected sell")?;
            plus(sum, asset.buy_cost)
        })
    }
    pub(super) fn retire(
        &mut self,
        capsule: &Capsule,
        cuts: &[(InstrumentId, pm_venue::BalanceBlock)],
    ) -> Result<()> {
        let mut next = self.clone();
        let anchor = capsule.anchor();
        if let Some(old) = self.floor {
            require(
                old.height != anchor.height || old.hash == anchor.hash,
                "historical execution block conflict",
            )?;
        }
        if self.floor.is_none_or(|old| anchor.height > old.height) {
            next.floor = Some(anchor);
        }
        let terms = capsule.terms()?;
        next.cuts.clear();
        for &(instrument, block) in cuts {
            if next.supports_height(block.height) {
                continue;
            }
            let mut debt = self
                .authorization_debts(instrument, block)
                .ok_or(Error::Invalid("untracked retired authorization cut"))?;
            if anchor.height > block.height {
                debt.cash = debt
                    .cash
                    .checked_sub(terms.cash_delta().micros().min(0))
                    .ok_or(Error::Invalid("historical cash debit"))?;
                if instrument == capsule.instrument()? {
                    debt.shares = debt
                        .shares
                        .checked_sub(terms.share_delta().micros().min(0))
                        .ok_or(Error::Invalid("historical share debit"))?;
                }
            }
            next.cuts
                .insert((instrument, block.height, block.hash), debt);
        }
        require(next.cuts.len() <= 768, "historical authorization cut bound")?;
        next.cash = plus(next.cash, terms.cash_delta().micros())?;
        let asset = next.assets.entry(capsule.instrument()?).or_default();
        asset.shares = plus(asset.shares, terms.share_delta().micros())?;
        if terms.side() == Side::Buy {
            asset.buy_cost = plus(
                asset.buy_cost,
                plus(terms.gross_cash()?.micros(), terms.cash_fee().micros())?,
            )?;
        } else {
            asset.sold = true;
        }
        require(
            next.assets.len() <= crate::instruments::LIMIT,
            "historical execution instrument bound",
        )?;
        next.count = self
            .count
            .checked_add(1)
            .ok_or(Error::Invalid("historical execution count"))?;
        next.digest = pm_codec::sha256(&serde_json::to_vec(&(
            "authenticated-execution-history-v1",
            self.digest,
            next.count,
            capsule.digest()?,
        ))?);
        *self = next;
        Ok(())
    }
}
