//! Instrument qualification is separate from the account's one cash owner.
//! Format 6 binds every instrument decision; legacy histories select the primary.
use crate::{model::Account, require, Error, Result};
use pm_types::{InstrumentId, Price};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path};

pub const LIMIT: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub token: String,
    pub tick: String,
}
impl Config {
    pub fn state(&self) -> Result<State> {
        let id = InstrumentId::from_decimal_str(&self.token)?;
        let tick = Price::from_decimal_str(&self.tick)?;
        Ok(State {
            id,
            tick,
            balances: None,
            authorizations: None,
            market: None,
            #[cfg(feature = "market-stream")]
            book_feed: None,
        })
    }
}
#[derive(Clone)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct State {
    pub id: InstrumentId,
    pub tick: Price,
    pub balances: Option<crate::balances::Tracking>,
    pub authorizations: Option<crate::authorizations::Tracking>,
    pub market: Option<crate::markets::Tracking>,
    #[cfg(feature = "market-stream")]
    pub book_feed: Option<crate::book_feed::Tracking>,
}
impl Account {
    /// Select qualification before validating the full intent so malformed
    /// orders still receive the legacy durable market rejection decision.
    pub fn input_instrument(&self, input: &crate::model::Input) -> Result<InstrumentId> {
        let id = if self.opening.version == 6 {
            InstrumentId::from_decimal_str(&input.token)?
        } else {
            self.primary.id
        };
        self.instrument(id)?;
        Ok(id)
    }
    pub fn instrument(&self, id: InstrumentId) -> Result<&State> {
        #[cfg(feature = "auto-strategy")]
        if let Some(asset) = self.historical_instrument.as_ref().filter(|a| a.id == id) {
            return Ok(asset);
        }
        if id == self.primary.id {
            Ok(&self.primary)
        } else {
            self.additional
                .get(&id)
                .ok_or(Error::Invalid("unregistered account instrument"))
        }
    }
    pub fn instrument_mut(&mut self, id: InstrumentId) -> Result<&mut State> {
        #[cfg(feature = "auto-strategy")]
        if let Some(asset) = self.historical_instrument.as_mut().filter(|a| a.id == id) {
            return Ok(asset);
        }
        if id == self.primary.id {
            Ok(&mut self.primary)
        } else {
            self.additional
                .get_mut(&id)
                .ok_or(Error::Invalid("unregistered account instrument"))
        }
    }
    pub fn instrument_ids(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        std::iter::once(self.primary.id).chain(self.additional.keys().copied())
    }
    pub fn scope(&self, id: InstrumentId) -> Result<Option<[u8; 32]>> {
        self.instrument(id)?;
        require(
            self.opening.version == 6 || id == self.primary.id,
            "legacy instrument scope",
        )?;
        Ok((self.opening.version == 6).then_some(id.bytes()))
    }
    pub fn scoped_instrument(&self, scope: Option<[u8; 32]>) -> Result<InstrumentId> {
        require(
            (self.opening.version == 6) == scope.is_some(),
            "instrument scope/version mismatch",
        )?;
        let id = scope
            .map(InstrumentId::new)
            .transpose()?
            .unwrap_or(self.primary.id);
        self.instrument(id)?;
        Ok(id)
    }
}

/// Portfolio files may contain 256 full-width instrument identifiers.
pub fn read(path: &Path) -> Result<Vec<Config>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        version: u8,
        instruments: Vec<Config>,
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(65_537)
        .read_to_end(&mut bytes)?;
    require(bytes.len() <= 65_536, "portfolio file bound")?;
    let file: File = serde_json::from_slice(&bytes)?;
    require(
        file.version == 1 && !file.instruments.is_empty() && file.instruments.len() <= LIMIT,
        "portfolio file version/bound",
    )?;
    Ok(file.instruments)
}
// Field order preserves the old sorted JSON map used by automation digests.
#[derive(Serialize)]
pub struct View {
    authorizations: Option<serde_json::Value>,
    available_cash_micros: i64,
    available_shares_micros: i64,
    balances: Option<serde_json::Value>,
    pub held: Option<String>,
    inventory_micros: i64,
    ledger_available_cash_micros: i64,
    ledger_available_shares_micros: i64,
    market: Option<serde_json::Value>,
    settled_shares_micros: i64,
    share_fees_micros: i64,
    tick_pips: u32,
    token: String,
}
impl Account {
    pub fn portfolio_view(&self) -> Result<Vec<View>> {
        self.instrument_ids()
            .map(|id| {
                let asset = self.instrument(id)?;
                let mut token = [0u8; 78];
                let token = id.write_decimal(&mut token)?.to_owned();
                let ledger = self.execution.book().ledger(id)?;
                let (cash, shares) = self.available_for(id)?;
                // Both fields describe this immutable account at the same instant.
                let (authorizations, spendable) = if asset.authorizations.is_some() {
                    let budget = self.authorization_budget_for(id)?;
                    let view = self.authorization_summary_with_budget(id, budget)?;
                    let spendable = self.check_spendable_gates(id).and_then(|()| {
                        budget
                            .map(|b| (b.cash, b.shares))
                            .ok_or(Error::Invalid("authorization gate holds new orders"))
                    });
                    (Some(view), spendable)
                } else {
                    (None, self.spendable_for(id))
                };
                let (funds, held) = match spendable {
                    Ok(funds) => (funds, None),
                    Err(error) => ((0, 0), Some(error.to_string())),
                };
                Ok(View {
                    authorizations,
                    available_cash_micros: funds.0,
                    available_shares_micros: funds.1,
                    balances: asset
                        .balances
                        .as_ref()
                        .map(|b| serde_json::to_value(b.view()))
                        .transpose()?,
                    held,
                    inventory_micros: ledger.inventory()?.micros(),
                    ledger_available_cash_micros: cash,
                    ledger_available_shares_micros: shares,
                    market: asset
                        .market
                        .as_ref()
                        .map(|m| m.view(self.market_ready_for(id).unwrap_or(false))),
                    settled_shares_micros: ledger.settled_shares().micros(),
                    share_fees_micros: ledger.share_fees().micros(),
                    tick_pips: asset.tick.pips(),
                    token,
                })
            })
            .collect()
    }
}
