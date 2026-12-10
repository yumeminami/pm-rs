//! Direct summary projections avoid building and recopying JSON object trees.
//! Field order and omission are the legacy digest contract: keep keys sorted.
//! Tests compare every summary against 4fc0f7b; see AUTOMATION_RECOVERY.md.
use super::*;
use serde_json::Value;
#[cfg(feature = "auto-strategy")]
#[path = "summary_cache.rs"]
mod cache;
#[cfg(feature = "auto-strategy")]
pub(crate) use cache::OrderCache;

#[derive(Default, Serialize)]
struct Summary<O> {
    account: Value,
    accounting_version: u8,
    alarm: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorizations: Option<Value>,
    #[cfg(feature = "auto-strategy")]
    #[serde(skip_serializing_if = "Option::is_none")]
    automation: Option<Value>,
    available_cash_micros: i64,
    available_shares_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    balance_binding: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    balances: Option<Value>,
    #[cfg(feature = "market-stream")]
    #[serde(skip_serializing_if = "Option::is_none")]
    book_feed: Option<Value>,
    cash_fees_micros: i64,
    cash_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    clob: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clock: Option<Value>,
    financial_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    funds_qualified: Option<bool>,
    #[cfg(feature = "auto-strategy")]
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instruments: Option<Vec<crate::instruments::View>>,
    inventory_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger_available_cash_micros: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger_available_shares_micros: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_placement_qualified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    market: Option<Value>,
    mode: &'static str,
    orders: O,
    placement_hold: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    portfolio_qualified: Option<bool>,
    #[cfg(feature = "auto-strategy")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    redemption_work: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    redemptions: Vec<crate::redemptions::View>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_active: Option<bool>,
    share_fees_micros: i64,
}

#[derive(Serialize, PartialEq, Eq)]
struct OrderView {
    #[serde(skip_serializing_if = "Option::is_none")]
    buy_budget_micros: Option<i64>,
    discovered_trades: usize,
    discovery_cursor: Option<String>,
    discovery_error: Option<String>,
    discovery_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    executed_cash_micros: Option<i64>,
    executed_micros: i64,
    #[serde(serialize_with = "serialize_order_hash")]
    hash: [u8; 32],
    held: i64,
    id: u64,
    matched_micros: i64,
    needs_reconcile: bool,
    net_filled_micros: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    post_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_minimum_share_micros: Option<i64>,
    #[serde(serialize_with = "serialize_order_state")]
    state: OrderState,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unsigned: bool,
}
// Keep native values in the equality key. Format only when an order row changes.
fn serialize_order_hash<S: serde::Serializer>(
    hash: &[u8; 32],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(&format!("0x{}", hex::encode(hash)))
}
fn serialize_order_state<S: serde::Serializer>(
    state: &OrderState,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{state:?}"))
}
impl OrderView {
    fn new(o: &Order) -> Result<Self> {
        let budget = o.intent.budget();
        Ok(Self {
            buy_budget_micros: budget.map(|b| b.cash().micros()),
            discovered_trades: o.discovery.trades.len(),
            discovery_cursor: o.discovery.cursor.clone(),
            discovery_error: o.discovery.error.clone(),
            discovery_pending: o.discovery.pending(),
            executed_cash_micros: budget.map(|_| o.executed().gross_cash.unwrap_or(0)),
            executed_micros: o.executed().gross,
            hash: o.hash,
            held: match o.risk_hold()? {
                Hold::Cash(n) => n.micros(),
                Hold::Shares(n) => n.map_or(0, Qty::micros),
            },
            id: o.input.id,
            matched_micros: o.matched(),
            needs_reconcile: o.core().risk().needs_reconcile(),
            net_filled_micros: o.executed().net,
            post_only: o.input.post_only,
            signed_minimum_share_micros: budget.map(|b| b.minimum_shares().micros()),
            state: o.state(),
            unsigned: o.unsigned,
        })
    }
}
impl Account {
    pub fn summary(&self, placement_hold: bool) -> Result<String> {
        let orders: Vec<_> = self
            .execution
            .orders()
            .values()
            .map(OrderView::new)
            .collect::<Result<_>>()?;
        self.summary_orders(placement_hold, orders)
    }
    fn summary_orders<O: Serialize + Default>(
        &self,
        placement_hold: bool,
        orders: O,
    ) -> Result<String> {
        let (cash, shares) = self.available()?;
        let alarm = self.alarm
            || cash < 0
            || shares < 0
            || placement_hold
            || self
                .execution
                .orders()
                .values()
                .any(|o| o.state() == OrderState::UnknownHeld);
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
        let mut summary = Summary {
            #[cfg(feature = "auto-strategy")]
            redemption_work: self.redemption_work_view(),
            redemptions: self
                .redemptions
                .iter()
                .map(crate::redemptions::View::from)
                .collect(),
            #[cfg(feature = "auto-strategy")]
            history: self
                .history
                .as_ref()
                .map(|h| h.view(self.execution.book().len())),
            account: self.identity.summary(),
            accounting_version: self.opening.version,
            alarm,
            available_cash_micros: cash,
            available_shares_micros: shares,
            cash_fees_micros: self.execution_ledger()?.cash_fees().micros(),
            cash_micros: ledger_cash,
            financial_pending: self.financial_pending(),
            inventory_micros: inventory,
            mode: match self.opening.version {
                4..=6 => "authenticated",
                3 => "configured-loopback",
                _ => "loopback",
            },
            orders,
            placement_hold,
            share_fees_micros: self.execution_ledger()?.share_fees().micros(),
            ..Summary::default()
        };
        if let Some(runtime) = &self.runtime {
            summary.runtime = Some(serde_json::to_value(runtime)?);
            summary.service_active = Some(false);
        }
        if let Some(binding) = &self.opening.clob {
            summary.clob = Some(serde_json::to_value(binding)?);
            summary.live_placement_qualified = Some(false);
        }
        if let Some(tracking) = &self.primary.balances {
            let budget = self.balance_budget()?;
            let funds = budget.unwrap_or_default();
            summary.balances = Some(serde_json::to_value(tracking.view())?);
            summary.funds_qualified = Some(budget.is_some());
            summary.balance_binding = Some(serde_json::to_value(&tracking.binding)?);
            summary.ledger_available_cash_micros = Some(cash);
            summary.ledger_available_shares_micros = Some(shares);
            summary.available_cash_micros = funds.cash;
            summary.available_shares_micros = funds.shares;
            summary.alarm = alarm || budget.is_none();
        }
        if self.primary.authorizations.is_some() {
            let budget = self.authorization_budget()?;
            let funds = budget.unwrap_or_default();
            summary.authorizations =
                Some(self.authorization_summary_with_budget(self.primary.id, budget)?);
            summary.available_cash_micros = funds.cash;
            summary.available_shares_micros = funds.shares;
            summary.alarm |= budget.is_none();
        }
        if let Some(clock) = &self.clock {
            summary.clock = Some(clock.view());
            if !clock.ready() {
                summary.hold();
            }
        }
        if let Some(market) = &self.primary.market {
            summary.market = Some(market.view(self.market_ready()));
            if !self.market_ready() {
                summary.hold();
            }
        }
        #[cfg(feature = "market-stream")]
        if let Some(feed) = &self.primary.book_feed {
            summary.book_feed = Some(serde_json::json!({"historical":feed.view()?}));
        }
        if self.opening.version == 6 {
            let assets = self.portfolio_view()?;
            summary.portfolio_qualified = Some(assets.iter().all(|a| a.held.is_none()));
            summary.instruments = Some(assets);
            if self.primary.balances.is_none() || self.primary.authorizations.is_none() {
                summary.hold();
            }
        }
        #[cfg(feature = "auto-strategy")]
        if let Some(automation) = &self.automation {
            summary.automation = Some(automation.view());
        }
        let bytes = serde_json::to_string(&summary)?;
        #[cfg(test)]
        require(
            bytes == self.reference_summary(placement_hold)?,
            "summary differs from legacy bytes",
        )?;
        Ok(bytes)
    }
}
impl<O> Summary<O> {
    fn hold(&mut self) {
        self.available_cash_micros = 0;
        self.available_shares_micros = 0;
        self.alarm = true;
    }
}
