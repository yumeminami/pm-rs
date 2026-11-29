//! Account folds use checked integer units. Format 2 separates matched progress
//! from execution money; missing executions retain risk, even on terminal orders.
use crate::{require, Error, Result};
use pm_ledger::{Ledger, SettlementLedger};
use pm_oms::OrderState;
use pm_risk::{Hold, Reservation, RiskDecision};
use pm_types::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub id: u64,
    pub token: String,
    pub side: String,
    pub price: String,
    #[serde(default)]
    pub size: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_budget: Option<BuyBudgetInput>,
    pub order_type: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub post_only: bool,
    pub expiration: u64,
    pub salt: u64,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub cash_fee_cap: i64,
    #[serde(default)]
    pub share_fee_cap: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BuyBudgetInput {
    pub version: u8,
    pub cash: String,
    pub tick: String,
}
impl Input {
    pub fn intent(&self) -> Result<Intent> {
        Ok(self.submission()?.intent())
    }
    pub fn submission(&self) -> Result<pm_oms::Submission> {
        require(
            self.cash_fee_cap >= 0 && self.share_fee_cap >= 0,
            "negative fee cap",
        )?;
        let id = IntentId::new(self.id)?;
        let token = InstrumentId::from_decimal_str(&self.token)?;
        let side = match self.side.as_str() {
            "BUY" => Side::Buy,
            "SELL" => Side::Sell,
            _ => return Err(Error::Invalid("side")),
        };
        let price = Price::from_decimal_str(&self.price)?;
        let kind = match self.order_type.as_str() {
            "GTD" => OrderType::Gtd,
            "FAK" => OrderType::Fak,
            "FOK" => OrderType::Fok,
            _ => return Err(Error::Invalid("order type")),
        };
        let intent = match &self.buy_budget {
            Some(b) => {
                require(b.version == 1, "unsupported buy budget version")?;
                require(
                    self.size.is_empty() && side == Side::Buy && self.expiration == 0,
                    "budget requires BUY, no size, and zero expiration",
                )?;
                Intent::buy_budget(
                    id,
                    token,
                    BuyBudget::new(
                        Micros::from_decimal_str(&b.cash)?,
                        price,
                        Price::from_decimal_str(&b.tick)?,
                    )?,
                    kind,
                )?
            }
            None => Intent::new(
                id,
                token,
                side,
                price,
                Qty::from_decimal_str(&self.size)?,
                kind,
                UnixSeconds::new(self.expiration),
            )?,
        };
        pm_oms::Submission::new(intent, self.post_only)
            .map_err(|_| Error::Invalid("post-only requires GTD"))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portfolio: Option<Vec<crate::instruments::Config>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clob: Option<pm_venue::ClobBinding>,
    pub version: u8,
    pub cash: i64,
    pub token: String,
    pub tick: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::identity::Identity>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub response_seq: u64,
    pub id: u64,
    pub state: String,
    pub matched: i64,
    pub alarm: bool,
    #[serde(default)]
    pub definitive: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionStats {
    pub gross: i64,
    pub net: i64,
    pub cash_fees: i64,
    pub share_fees: i64,
    pub reversed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_cash: Option<i64>,
}

pub type Order = crate::account::Record<OrderData>;

pub struct OrderData {
    pub unsigned: bool,
    pub owner_ref: String,
    pub prepared_request: Option<pm_venue::RequestBinding>,
    pub cancel_request: Option<pm_venue::RequestBinding>,
    pub identity: crate::identity::Identity,
    pub input: Input,
    pub intent: Intent,
    pub hash: [u8; 32],
    pub reservation: Option<Reservation>,
    pub version: u8,
    pub receipt_source: Option<bool>,
    pub discovery: crate::discovery::DiscoveryState,
}
impl From<pm_risk::ExecutionTotals> for ExecutionStats {
    fn from(t: pm_risk::ExecutionTotals) -> Self {
        Self {
            gross: t.gross,
            net: t.net,
            cash_fees: t.cash_fees,
            share_fees: t.share_fees,
            reversed: t.reversed,
            gross_cash: t.gross_cash,
        }
    }
}
impl crate::account::Context for OrderData {
    fn execution_allowed(&self) -> bool {
        !self.unsigned
    }
    fn discovery(&self) -> pm_risk::Discovery {
        pm_risk::Discovery {
            quantity: self.discovery.quantity,
            cursor: self.discovery.cursor.is_some(),
            pending: self.intent.budget().is_some() && self.discovery.pending(),
        }
    }
    fn legacy_hold(&self) -> Option<Hold> {
        (self.version == 1).then(|| {
            self.reservation
                .as_ref()
                .map_or(Hold::Cash(Micros::new(0)), Reservation::held)
        })
    }
}
impl Order {
    pub fn executed(&self) -> ExecutionStats {
        self.core().risk().totals().into()
    }
    pub fn risk_hold(&self) -> Result<Hold> {
        self.hold()
    }
}

pub fn bounded_notional(price: Price, quantity: i64, ceil: bool) -> Result<i64> {
    require(quantity >= 0, "negative quantity")?;
    let product = i128::from(price.pips())
        .checked_mul(i128::from(quantity))
        .ok_or(TypesError::Overflow)?;
    let rounded = product
        .checked_add(if ceil { 9999 } else { 0 })
        .ok_or(TypesError::Overflow)?
        / 10_000;
    i64::try_from(rounded).map_err(|_| TypesError::Overflow.into())
}

pub struct Account {
    #[cfg(feature = "auto-strategy")]
    pub automation: Option<crate::automation::State>,
    pub primary: crate::instruments::State,
    pub additional: BTreeMap<InstrumentId, crate::instruments::State>,
    pub runtime: Option<crate::runtime_control::State>,
    pub clock: Option<crate::clocks::Tracking>,
    pub identity: crate::identity::Identity,
    pub opening: Opening,
    pub ledger: Ledger,
    pub execution: crate::account::ExecutionAccount<OrderData>,
    pub alarm: bool,
    pub receipt_anchors: BTreeMap<pm_ledger::ExecutionKey, crate::balances::Anchor>,
}
impl Account {
    pub fn new(opening: Opening) -> Result<Self> {
        require(
            matches!(opening.version, 1..=6),
            "unsupported engine version",
        )?;
        let primary = crate::instruments::Config {
            token: opening.token.clone(),
            tick: opening.tick.clone(),
        }
        .state()?;
        let mut additional = BTreeMap::new();
        require(
            (opening.version == 6) == opening.portfolio.is_some(),
            "portfolio/version mismatch",
        )?;
        if let Some(assets) = &opening.portfolio {
            require(
                !assets.is_empty() && assets.len() <= crate::instruments::LIMIT,
                "portfolio instrument bound",
            )?;
            let first = assets
                .first()
                .ok_or(Error::Invalid("empty portfolio"))?
                .state()?;
            price_on_market_tick(first.tick, first.tick)?;
            require(
                first.id == primary.id && first.tick == primary.tick,
                "portfolio primary differs",
            )?;
            for asset in assets.iter().skip(1) {
                let state = asset.state()?;
                price_on_market_tick(state.tick, state.tick)?;
                require(
                    state.id != primary.id && !additional.contains_key(&state.id),
                    "duplicate portfolio instrument",
                )?;
                additional.insert(state.id, state);
            }
        }
        let opening_assets: Vec<_> = std::iter::once(primary.id)
            .chain(additional.keys().copied())
            .map(|id| (id, Micros::new(0)))
            .collect();
        require(
            (opening.version >= 3) == opening.identity.is_some()
                && (opening.version >= 4) == opening.clob.is_some(),
            "account identity/version mismatch",
        )?;
        let identity = opening
            .identity
            .unwrap_or(crate::identity::Identity::legacy()?);
        identity.validate()?;
        require(
            identity.protocol_version != 3 || opening.version >= 4,
            "ExchangeV3 requires authenticated account",
        )?;
        require(
            opening.version == 6 || (opening.version == 5) != identity.wallet_signer.is_owner(),
            "session signer requires account format 5",
        )?;
        if let Some(binding) = &opening.clob {
            binding.validate()?;
        }
        Ok(Self {
            #[cfg(feature = "auto-strategy")]
            automation: None,
            primary,
            additional,
            runtime: None,
            clock: None,
            identity,
            ledger: Ledger::new(Micros::new(opening.cash))?,
            execution: crate::account::ExecutionAccount::new(
                Micros::new(opening.cash),
                &opening_assets,
                if opening.version == 6 {
                    crate::instruments::LIMIT
                } else {
                    opening_assets.len()
                },
                4096,
                None,
            )?,
            opening,
            alarm: false,
            receipt_anchors: BTreeMap::new(),
        })
    }
    pub fn execution_ledger(&self) -> Result<SettlementLedger> {
        Ok(self
            .execution
            .book()
            .ledger(InstrumentId::from_decimal_str(&self.opening.token)?)?)
    }
    pub fn available(&self) -> Result<(i64, i64)> {
        self.available_for(self.primary.id)
    }
    pub fn available_for(&self, instrument: InstrumentId) -> Result<(i64, i64)> {
        self.available_for_excluding(instrument, None)
    }
    /// Only an unsigned planned order can exclude its own hold for admission.
    pub fn available_for_excluding(
        &self,
        instrument: InstrumentId,
        excluded: Option<u64>,
    ) -> Result<(i64, i64)> {
        self.instrument(instrument)?;
        require(
            excluded.is_none_or(|id| self.execution.orders().get(&id).is_some_and(|o| o.unsigned)),
            "cannot exclude sent order risk",
        )?;
        let available = if self.opening.version == 1 {
            let value = if excluded.is_none() {
                self.execution.available_from(
                    instrument,
                    self.ledger.cash().micros(),
                    self.ledger.inventory().map_or(0, Qty::micros),
                )?
            } else {
                self.execution.available_from_excluding(
                    instrument,
                    self.ledger.cash().micros(),
                    self.ledger.inventory().map_or(0, Qty::micros),
                    excluded,
                )?
            };
            require(value.0 >= 0 && value.1 >= 0, "negative available balance")?;
            value
        } else {
            let ledger = self.execution.book().ledger(instrument)?;
            if excluded.is_none() {
                self.execution.available(instrument)?
            } else {
                self.execution.available_from_excluding(
                    instrument,
                    ledger.available_cash()?.micros(),
                    ledger.available_shares()?.micros(),
                    excluded,
                )?
            }
        };
        Ok(available)
    }
    pub fn reserve(&self, input: &Input) -> Result<Reservation> {
        let intent = input.intent()?;
        require(
            !input.post_only || self.opening.version >= 4,
            "post-only requires authenticated account",
        )?;
        self.identity.positions()?.check_intent(intent)?;
        self.market_order_allowed(input)?;
        let existing = self.execution.orders().get(&input.id);
        let excluded = existing
            .filter(|o| o.unsigned && o.core().active() && o.input == *input)
            .map(|_| input.id);
        require(existing.is_none() || excluded.is_some(), "duplicate intent")?;
        require(
            self.opening.version >= 2 || (input.cash_fee_cap == 0 && input.share_fee_cap == 0),
            "legacy account does not support fee caps",
        )?;
        let asset = self.instrument(intent.instrument())?;
        let tick = match &asset.market {
            Some(m) => m.meta()?.tick,
            None => asset.tick,
        };
        price_on_market_tick(intent.price(), tick)?;
        require(
            intent.budget().is_none_or(|b| b.tick() == tick),
            "budget tick mismatch",
        )?;
        let reservation = match pm_risk::reserve(&intent) {
            RiskDecision::Reserved(r) => r,
            RiskDecision::Rejected(e) => return Err(e.into()),
        };
        let (cash, shares) = self.spendable_for_excluding(intent.instrument(), excluded)?;
        require(
            match reservation.held() {
                Hold::Cash(n) => {
                    cash >= n
                        .micros()
                        .checked_add(input.cash_fee_cap)
                        .ok_or(TypesError::Overflow)?
                }
                Hold::Shares(n) => {
                    shares
                        >= n.map_or(0, Qty::micros)
                            .checked_add(input.share_fee_cap)
                            .ok_or(TypesError::Overflow)?
                }
            },
            "insufficient available funds",
        )?;
        Ok(reservation)
    }
    pub fn prepared(&mut self, input: Input, hash: [u8; 32]) -> Result<()> {
        let reservation = self.reserve(&input)?;
        #[cfg(feature = "auto-strategy")]
        if self.automation.is_some() {
            self.automation_preparable(&input)?;
        }
        self.unique_hash(&hash)?;
        let intent = input.intent()?;
        if let Some(order) = self.execution.order_mut(&input.id) {
            require(
                order.unsigned && order.input == input && order.intent == intent,
                "planned input differs",
            )?;
            order.unsigned = false;
            order.hash = hash;
            return Ok(());
        }
        let risk = pm_risk::OrderRisk::new(
            intent,
            Micros::new(input.cash_fee_cap),
            Micros::new(input.share_fee_cap),
        )?;
        self.execution.insert(Order::new(
            risk,
            OrderData {
                unsigned: false,
                owner_ref: self.opening.clob.as_ref().map_or_else(
                    || crate::wire::OWNER.into(),
                    |b| hex::encode(b.owner_sha256),
                ),
                prepared_request: None,
                cancel_request: None,
                identity: self.identity,
                input,
                intent,
                hash,
                reservation: (self.opening.version == 1).then_some(reservation),
                version: self.opening.version,
                receipt_source: None,
                discovery: crate::discovery::DiscoveryState::default(),
            },
        )?)?;
        Ok(())
    }
    pub fn unique_hash(&self, hash: &[u8; 32]) -> Result<()> {
        require(
            self.execution
                .orders()
                .values()
                .all(|order| &order.hash != hash),
            "order hash already belongs to an intent",
        )
    }
    pub fn observe(&mut self, observation: &Observation) -> Result<()> {
        let order = self
            .execution
            .order_mut(&observation.id)
            .ok_or(Error::Invalid("unknown intent"))?;
        require(
            !order.unsigned,
            "unsigned order cannot receive exchange observations",
        )?;
        require(
            observation.matched >= order.matched()
                && (order.intent.budget().is_some()
                    || observation.matched <= order.intent.signed_shares().micros()),
            "bad cumulative fill",
        )?;
        let delta = observation
            .matched
            .checked_sub(order.matched())
            .ok_or(TypesError::Overflow)?;
        if delta > 0 && self.opening.version == 1 {
            require(!order.terminal(), "fill after terminal")?;
            let shares = Qty::new(delta)?;
            let cost = notional(order.intent.price(), shares)?;
            let mut ledger = self.ledger;
            ledger.apply(order.intent.side(), cost, shares)?;
            let spent = match order.intent.side() {
                Side::Buy => Hold::Cash(cost),
                Side::Sell => Hold::Shares(Some(shares)),
            };
            order
                .reservation
                .as_mut()
                .ok_or(Error::Invalid("missing reservation"))?
                .apply(spent)?;
            self.ledger = ledger;
        }
        let state = if observation.state == format!("{:?}", order.state()) {
            order.state()
        } else {
            match observation.state.as_str() {
                "Ack" => OrderState::Ack,
                "Live" => OrderState::Live,
                "PartiallyFilled" => OrderState::PartiallyFilled,
                "Matched" => OrderState::Matched,
                "Canceled" => OrderState::Canceled,
                "CancelUnknown" => OrderState::CancelUnknown,
                _ => return Err(Error::Invalid("observation state")),
            }
        };
        order.observe_state(
            state,
            observation.matched,
            observation.definitive && !observation.alarm,
        )?;
        if order.terminal() {
            if let Some(reservation) = order.reservation.take() {
                reservation
                    .release(pm_risk::ReleaseReason::Canceled)
                    .map_err(|_| Error::Invalid("release"))?;
            }
        }
        self.alarm |= observation.alarm;
        self.available()?;
        Ok(())
    }
    pub fn summary(&self, placement_hold: bool) -> Result<String> {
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
            let assets = self.portfolio_view()?;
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
        Ok(serde_json::to_string(&summary)?)
    }
    pub fn financial_pending(&self) -> bool {
        self.opening.version >= 2
            && self.execution.orders().values().any(|o| {
                o.core().risk().pending(pm_risk::Discovery::default()) || o.discovery.pending()
            })
    }
}
