//! JSON builders frozen from 4fc0f7b: byte-for-byte compatibility oracle in tests.
//! Summary bytes participate in version-1 digests, including omission and nulls.
//! New history-enabled accounts append their explicitly versioned projection.
use super::*;
impl Account {
    pub(crate) fn reference_summary(&self, placement_hold: bool) -> Result<String> {
        let (cash, shares) = self.available()?;
        let alarm = self.alarm
            || cash < 0
            || shares < 0
            || placement_hold
            || self
                .execution
                .orders()
                .values()
                .any(|order| order.state() == OrderState::UnknownHeld);
        let orders: Vec<_> = self.execution.orders().values().map(|o| {
            let mut value = serde_json::json!({
            "id": o.input.id, "hash": format!("0x{}", hex::encode(o.hash)), "state": format!("{:?}", o.state()),
            "matched_micros": o.matched(), "executed_micros":o.executed().gross,"net_filled_micros":o.executed().net,"needs_reconcile":o.core().risk().needs_reconcile(),
            "discovered_trades":o.discovery.trades.len(),"discovery_pending":o.discovery.pending(),"discovery_cursor":o.discovery.cursor,"discovery_error":o.discovery.error,
            "held": match o.risk_hold()? { Hold::Cash(n) => n.micros(), Hold::Shares(n) => n.map_or(0, Qty::micros) }
            });
            if o.input.post_only {
                value.as_object_mut().ok_or(Error::Invalid("order summary object"))?
                    .insert("post_only".into(), serde_json::json!(true));
            }
            if o.unsigned {
                value.as_object_mut().ok_or(Error::Invalid("order summary object"))?
                    .insert("unsigned".into(), serde_json::json!(true));
            }
            if let Some(b) = o.intent.budget() {
                let fields = value.as_object_mut().ok_or(Error::Invalid("order summary object"))?;
                fields.insert("buy_budget_micros".into(), serde_json::json!(b.cash().micros()));
                fields.insert("signed_minimum_share_micros".into(), serde_json::json!(b.minimum_shares().micros()));
                fields.insert("executed_cash_micros".into(), serde_json::json!(o.executed().gross_cash.unwrap_or(0)));
            }
            Ok(value)
        }).collect::<Result<_>>()?;
        let (ledger_cash, inventory) = if self.opening.version == 1 {
            (
                self.ledger.cash().micros(),
                self.ledger.inventory().map_or(0, Qty::micros),
            )
        } else {
            (
                self.execution_ledger()?.cash()?.micros(),
                self.execution_ledger()?.inventory()?.micros(),
            )
        };
        let mut summary = serde_json::json!({ "mode": match self.opening.version {4..=6 => "authenticated",3 => "configured-loopback",_ => "loopback"}, "account":self.identity.summary(), "accounting_version":self.opening.version,"cash_micros": ledger_cash,
            "inventory_micros": inventory, "available_cash_micros": cash,
            "available_shares_micros": shares, "placement_hold": placement_hold,"financial_pending":self.financial_pending(),
            "cash_fees_micros":self.execution_ledger()?.cash_fees().micros(),"share_fees_micros":self.execution_ledger()?.share_fees().micros(),
            "alarm": alarm, "orders": orders });
        if let Some(runtime) = &self.runtime {
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            fields.insert("runtime".into(), serde_json::to_value(runtime)?);
            fields.insert("service_active".into(), serde_json::json!(false));
        }
        #[cfg(feature = "auto-strategy")]
        if !self.redemption_work.is_empty() {
            summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?
                .insert(
                    "redemption_work".into(),
                    serde_json::to_value(self.redemption_work_view())?,
                );
        }
        if !self.redemptions.is_empty() {
            summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?
                .insert(
                    "redemptions".into(),
                    serde_json::Value::Array(self.redemptions.iter().map(|r| {
                        serde_json::json!({"block_hash":r.block_hash,"block_number":r.block_number,"cash_micros":r.cash_micros,
                            "positions":r.positions,"transaction":r.transaction})
                    }).collect()),
                );
        }
        if let Some(binding) = &self.opening.clob {
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            fields.insert("clob".into(), serde_json::to_value(binding)?);
            fields.insert("live_placement_qualified".into(), serde_json::json!(false));
        }
        if let Some(tracking) = &self.primary.balances {
            let budget = self.balance_budget()?;
            let funds = budget.unwrap_or_default();
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            fields.insert("balances".into(), serde_json::to_value(tracking.view())?);
            fields.insert(
                "funds_qualified".into(),
                serde_json::json!(budget.is_some()),
            );
            fields.insert(
                "balance_binding".into(),
                serde_json::to_value(&tracking.binding)?,
            );
            fields.insert(
                "ledger_available_cash_micros".into(),
                serde_json::json!(cash),
            );
            fields.insert(
                "ledger_available_shares_micros".into(),
                serde_json::json!(shares),
            );
            fields.insert(
                "available_cash_micros".into(),
                serde_json::json!(funds.cash),
            );
            fields.insert(
                "available_shares_micros".into(),
                serde_json::json!(funds.shares),
            );
            fields.insert("alarm".into(), serde_json::json!(alarm || budget.is_none()));
        }
        if self.primary.authorizations.is_some() {
            let budget = self.authorization_budget()?;
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            let funds = budget.unwrap_or_default();
            fields.insert("authorizations".into(), self.authorization_summary()?);
            fields.insert(
                "available_cash_micros".into(),
                serde_json::json!(funds.cash),
            );
            fields.insert(
                "available_shares_micros".into(),
                serde_json::json!(funds.shares),
            );
            if budget.is_none() {
                fields.insert("alarm".into(), serde_json::json!(true));
            }
        }
        if let Some(clock) = &self.clock {
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            fields.insert("clock".into(), clock.view());
            if !clock.ready() {
                fields.insert("available_cash_micros".into(), serde_json::json!(0));
                fields.insert("available_shares_micros".into(), serde_json::json!(0));
                fields.insert("alarm".into(), serde_json::json!(true));
            }
        }
        if let Some(market) = &self.primary.market {
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            fields.insert("market".into(), market.view(self.market_ready()));
            if !self.market_ready() {
                fields.insert("available_cash_micros".into(), serde_json::json!(0));
                fields.insert("available_shares_micros".into(), serde_json::json!(0));
                fields.insert("alarm".into(), serde_json::json!(true));
            }
        }
        #[cfg(feature = "market-stream")]
        if let Some(feed) = &self.primary.book_feed {
            summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?
                .insert(
                    "book_feed".into(),
                    serde_json::json!({"historical":feed.view()?}),
                );
        }
        if self.opening.version == 6 {
            let assets = self.reference_portfolio_view()?;
            let qualified = assets
                .iter()
                .all(|a| a.get("held").is_some_and(serde_json::Value::is_null));
            let fields = summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?;
            fields.insert("instruments".into(), serde_json::to_value(assets)?);
            fields.insert("portfolio_qualified".into(), serde_json::json!(qualified));
            if self.primary.balances.is_none() || self.primary.authorizations.is_none() {
                fields.insert("available_cash_micros".into(), serde_json::json!(0));
                fields.insert("available_shares_micros".into(), serde_json::json!(0));
                fields.insert("alarm".into(), serde_json::json!(true));
            }
        }
        #[cfg(feature = "auto-strategy")]
        if let Some(automation) = &self.automation {
            summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?
                .insert("automation".into(), automation.view());
        }
        #[cfg(feature = "auto-strategy")]
        if let Some(history) = &self.history {
            summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?
                .insert("history".into(), history.view(self.execution.book().len()));
        }
        Ok(serde_json::to_string(&summary)?)
    }
}
impl Account {
    fn reference_portfolio_view(&self) -> Result<Vec<serde_json::Value>> {
        self.instrument_ids().map(|id| {
            let asset = self.instrument(id)?;
            let mut token = [0u8; 78];
            let token = id.write_decimal(&mut token)?;
            let ledger = self.execution.book().ledger(id)?;
            let (cash, shares) = self.available_for(id)?;
            let spendable = self.spendable_for(id);
            let (funds, held) = match spendable {
                Ok(funds) => (funds, None),
                Err(error) => ((0,0), Some(error.to_string())),
            };
            Ok(serde_json::json!({
                "token": token, "tick_pips": asset.tick.pips(),
                "inventory_micros": ledger.inventory()?.micros(),
                "settled_shares_micros": ledger.settled_shares().micros(),
                "share_fees_micros": ledger.share_fees().micros(),
                "ledger_available_cash_micros": cash, "ledger_available_shares_micros": shares,
                "available_cash_micros": funds.0, "available_shares_micros": funds.1,
                "held": held,
                "balances": asset.balances.as_ref().map(|b| b.view()),
                "authorizations": if asset.authorizations.is_some() {Some(self.authorization_summary_for(id)?)} else {None},
                "market": asset.market.as_ref().map(|m| m.view(self.market_ready_for(id).unwrap_or(false))),
            }))
        }).collect()
    }
}
