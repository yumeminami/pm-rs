//! Account folds use checked integer units. Format 2 separates matched progress
//! from execution money; missing executions retain risk, even on terminal orders.
use crate::{require, Error, Result};
use pm_ledger::{Ledger, PortfolioBook, SettlementLedger};
use pm_oms::{OrderEvent, OrderState};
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

pub struct Order {
    pub owner_ref: String,
    pub prepared_request: Option<pm_venue::RequestBinding>,
    pub cancel_request: Option<pm_venue::RequestBinding>,
    pub identity: crate::identity::Identity,
    pub input: Input,
    pub intent: Intent,
    pub hash: [u8; 32],
    pub state: OrderState,
    pub reservation: Option<Reservation>,
    pub matched: i64,
    pub version: u8,
    pub executed: ExecutionStats,
    pub reconcile_needed: bool,
    pub receipt_source: Option<bool>,
    pub discovery: crate::discovery::DiscoveryState,
}
impl Order {
    pub fn terminal(&self) -> bool {
        matches!(
            self.state,
            OrderState::Matched | OrderState::Canceled | OrderState::Released
        )
    }
    pub fn transition(&mut self, event: OrderEvent) -> Result<()> {
        self.state =
            pm_oms::apply(Some(self.state), event)?.ok_or(Error::Invalid("missing state"))?;
        Ok(())
    }
    pub fn held(&self) -> Hold {
        self.reservation
            .as_ref()
            .map_or(Hold::Cash(Micros::new(0)), Reservation::held)
    }
    pub fn risk_hold(&self) -> Result<Hold> {
        self.risk_hold_with(self.executed, self.reconcile_needed)
    }
    pub fn risk_hold_with(&self, executed: ExecutionStats, reconcile_needed: bool) -> Result<Hold> {
        if self.version == 1 {
            return Ok(self.held());
        }
        if let Some(budget) = self.intent.budget() {
            return self.budget_hold(budget, executed, reconcile_needed);
        }
        let size = self.intent.signed_shares().micros();
        let matched = self.matched.max(self.discovery.quantity);
        let consumed = executed.gross.max(matched);
        let remaining = if self.terminal() {
            0
        } else {
            size.saturating_sub(consumed).max(0)
        };
        let missing = matched.saturating_sub(executed.gross).max(0);
        let quantity = if reconcile_needed {
            size.max(missing)
        } else {
            let held = remaining.checked_add(missing).ok_or(TypesError::Overflow)?;
            if self.discovery.cursor.is_some() {
                held.max(size.saturating_sub(executed.gross).max(0))
            } else {
                held
            }
        };
        let amount = match self.intent.side() {
            Side::Buy => bounded_notional(self.intent.price(), quantity, true)?.checked_add(
                if quantity > 0 {
                    self.input
                        .cash_fee_cap
                        .saturating_sub(executed.cash_fees)
                        .max(0)
                } else {
                    0
                },
            ),
            Side::Sell => quantity.checked_add(if quantity > 0 {
                self.input
                    .share_fee_cap
                    .saturating_sub(executed.share_fees)
                    .max(0)
            } else {
                0
            }),
        }
        .ok_or(TypesError::Overflow)?;
        Ok(match self.intent.side() {
            Side::Buy => Hold::Cash(Micros::new(amount)),
            Side::Sell => Hold::Shares(if amount == 0 {
                None
            } else {
                Some(Qty::new(amount)?)
            }),
        })
    }
    fn budget_hold(
        &self,
        budget: BuyBudget,
        executed: ExecutionStats,
        reconcile: bool,
    ) -> Result<Hold> {
        let missing = self.matched.max(self.discovery.quantity) > executed.gross;
        if self.terminal() && !missing && !reconcile && !self.discovery.pending() {
            return Ok(Hold::Cash(Micros::new(0)));
        }
        let cash = if reconcile {
            budget.cash().micros()
        } else {
            budget
                .cash()
                .micros()
                .saturating_sub(executed.gross_cash.unwrap_or(0))
                .max(0)
        };
        let fee = self
            .input
            .cash_fee_cap
            .saturating_sub(executed.cash_fees)
            .max(0);
        Ok(Hold::Cash(Micros::new(
            cash.checked_add(fee).ok_or(TypesError::Overflow)?,
        )))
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
    #[cfg(feature = "market-stream")]
    pub book_feed: Option<crate::book_feed::Tracking>,
    pub runtime: Option<crate::runtime_control::State>,
    pub market: Option<crate::markets::Tracking>,
    pub clock: Option<crate::clocks::Tracking>,
    pub identity: crate::identity::Identity,
    pub opening: Opening,
    pub ledger: Ledger,
    pub executions: PortfolioBook,
    pub orders: BTreeMap<u64, Order>,
    pub alarm: bool,
    pub balances: Option<crate::balances::Tracking>,
    pub authorizations: Option<crate::authorizations::Tracking>,
    pub receipt_anchors: BTreeMap<pm_ledger::ExecutionKey, crate::balances::Anchor>,
}
impl Account {
    pub fn new(opening: Opening) -> Result<Self> {
        require(
            matches!(opening.version, 1..=5),
            "unsupported engine version",
        )?;
        let instrument = InstrumentId::from_decimal_str(&opening.token)?;
        Price::from_decimal_str(&opening.tick)?;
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
            (opening.version == 5) != identity.wallet_signer.is_owner(),
            "session signer requires account format 5",
        )?;
        if let Some(binding) = &opening.clob {
            binding.validate()?;
        }
        Ok(Self {
            #[cfg(feature = "market-stream")]
            book_feed: None,
            runtime: None,
            market: None,
            clock: None,
            identity,
            ledger: Ledger::new(Micros::new(opening.cash))?,
            executions: PortfolioBook::new(
                Micros::new(opening.cash),
                &[(instrument, Micros::new(0))],
                1,
                4096,
            )?,
            opening,
            orders: BTreeMap::new(),
            alarm: false,
            balances: None,
            authorizations: None,
            receipt_anchors: BTreeMap::new(),
        })
    }
    pub fn execution_ledger(&self) -> Result<SettlementLedger> {
        Ok(self
            .executions
            .ledger(InstrumentId::from_decimal_str(&self.opening.token)?)?)
    }
    pub fn available(&self) -> Result<(i64, i64)> {
        let (cash, shares) = if self.opening.version == 1 {
            (
                self.ledger.cash().micros(),
                self.ledger.inventory().map_or(0, Qty::micros),
            )
        } else {
            (
                self.execution_ledger()?.available_cash()?.micros(),
                self.execution_ledger()?.available_shares()?.micros(),
            )
        };
        let (cash, shares) = self.available_after(cash, shares, None)?;
        if self.opening.version == 1 {
            require(cash >= 0 && shares >= 0, "negative available balance")?;
        }
        Ok((cash, shares))
    }
    pub fn available_after(
        &self,
        cash: i64,
        shares: i64,
        changed: Option<(u64, ExecutionStats, bool)>,
    ) -> Result<(i64, i64)> {
        let (mut cash, mut shares) = (i128::from(cash), i128::from(shares));
        for order in self.orders.values() {
            let hold = match changed {
                Some((id, stats, reconcile)) if id == order.input.id => {
                    order.risk_hold_with(stats, reconcile)?
                }
                _ => order.risk_hold()?,
            };
            match hold {
                Hold::Cash(n) => {
                    cash = cash
                        .checked_sub(i128::from(n.micros()))
                        .ok_or(TypesError::Overflow)?
                }
                Hold::Shares(n) => {
                    shares = shares
                        .checked_sub(i128::from(n.map_or(0, Qty::micros)))
                        .ok_or(TypesError::Overflow)?
                }
            }
        }
        Ok((
            i64::try_from(cash).map_err(|_| TypesError::Overflow)?,
            i64::try_from(shares).map_err(|_| TypesError::Overflow)?,
        ))
    }
    pub fn reserve(&self, input: &Input) -> Result<Reservation> {
        let intent = input.intent()?;
        require(
            !input.post_only || self.opening.version >= 4,
            "post-only requires authenticated account",
        )?;
        self.identity.positions()?.check_intent(intent)?;
        self.market_order_allowed(input)?;
        require(!self.orders.contains_key(&input.id), "duplicate intent")?;
        require(
            self.opening.version >= 2 || (input.cash_fee_cap == 0 && input.share_fee_cap == 0),
            "legacy account does not support fee caps",
        )?;
        let tick = match &self.market {
            Some(m) => m.meta()?.tick,
            None => Price::from_decimal_str(&self.opening.tick)?,
        };
        price_on_market_tick(intent.price(), tick)?;
        require(
            intent.budget().is_none_or(|b| b.tick() == tick),
            "budget tick mismatch",
        )?;
        require(
            intent.instrument() == InstrumentId::from_decimal_str(&self.opening.token)?,
            "different instrument",
        )?;
        let reservation = match pm_risk::reserve(&intent) {
            RiskDecision::Reserved(r) => r,
            RiskDecision::Rejected(e) => return Err(e.into()),
        };
        let (cash, shares) = self.spendable()?;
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
        self.unique_hash(&hash)?;
        let intent = input.intent()?;
        self.orders.insert(
            input.id,
            Order {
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
                state: OrderState::Unknown,
                reservation: (self.opening.version == 1).then_some(reservation),
                matched: 0,
                version: self.opening.version,
                executed: ExecutionStats::default(),
                reconcile_needed: false,
                receipt_source: None,
                discovery: crate::discovery::DiscoveryState::default(),
            },
        );
        Ok(())
    }
    pub fn unique_hash(&self, hash: &[u8; 32]) -> Result<()> {
        require(
            self.orders.values().all(|order| &order.hash != hash),
            "order hash already belongs to an intent",
        )
    }
    pub fn observe(&mut self, observation: &Observation) -> Result<()> {
        let order = self
            .orders
            .get_mut(&observation.id)
            .ok_or(Error::Invalid("unknown intent"))?;
        require(
            observation.matched >= order.matched
                && (order.intent.budget().is_some()
                    || observation.matched <= order.intent.signed_shares().micros()),
            "bad cumulative fill",
        )?;
        let delta = observation
            .matched
            .checked_sub(order.matched)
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
            order.matched = observation.matched;
        }
        if self.opening.version >= 2 {
            order.matched = observation.matched;
        }
        if observation.state != format!("{:?}", order.state) {
            let event = match observation.state.as_str() {
                "Ack" => OrderEvent::PlaceAccepted,
                "Live" => OrderEvent::Adopted,
                "PartiallyFilled" => OrderEvent::Partial(Qty::new(observation.matched)?),
                "Matched" => OrderEvent::Full(Qty::new(observation.matched)?),
                "Canceled" => OrderEvent::Canceled(Qty::new(observation.matched).ok()),
                "CancelUnknown" => OrderEvent::CancelReplyLost,
                _ => return Err(Error::Invalid("observation state")),
            };
            order.transition(event)?;
        }
        if order.terminal() {
            if let Some(reservation) = order.reservation.take() {
                reservation
                    .release(pm_risk::ReleaseReason::Canceled)
                    .map_err(|_| Error::Invalid("release"))?;
            }
        }
        if observation.definitive && !observation.alarm {
            order.reconcile_needed = false;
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
                .orders
                .values()
                .any(|order| order.state == OrderState::UnknownHeld);
        let orders: Vec<_> = self.orders.values().map(|o| {
            let mut value = serde_json::json!({
            "id": o.input.id, "hash": format!("0x{}", hex::encode(o.hash)), "state": format!("{:?}", o.state),
            "matched_micros": o.matched, "executed_micros":o.executed.gross,"net_filled_micros":o.executed.net,"needs_reconcile":o.reconcile_needed,
            "discovered_trades":o.discovery.trades.len(),"discovery_pending":o.discovery.pending(),"discovery_cursor":o.discovery.cursor,"discovery_error":o.discovery.error,
            "held": match o.risk_hold()? { Hold::Cash(n) => n.micros(), Hold::Shares(n) => n.map_or(0, Qty::micros) }
            });
            if o.input.post_only {
                value.as_object_mut().ok_or(Error::Invalid("order summary object"))?
                    .insert("post_only".into(), serde_json::json!(true));
            }
            if let Some(b) = o.intent.budget() {
                let fields = value.as_object_mut().ok_or(Error::Invalid("order summary object"))?;
                fields.insert("buy_budget_micros".into(), serde_json::json!(b.cash().micros()));
                fields.insert("signed_minimum_share_micros".into(), serde_json::json!(b.minimum_shares().micros()));
                fields.insert("executed_cash_micros".into(), serde_json::json!(o.executed.gross_cash.unwrap_or(0)));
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
        let mut summary = serde_json::json!({ "mode": match self.opening.version {4 | 5 => "authenticated",3 => "configured-loopback",_ => "loopback"}, "account":self.identity.summary(), "accounting_version":self.opening.version,"cash_micros": ledger_cash,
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
        if let Some(tracking) = &self.balances {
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
        if self.authorizations.is_some() {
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
        if let Some(market) = &self.market {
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
        if let Some(feed) = &self.book_feed {
            summary
                .as_object_mut()
                .ok_or(Error::Invalid("summary object"))?
                .insert(
                    "book_feed".into(),
                    serde_json::json!({"historical":feed.view()?}),
                );
        }
        Ok(serde_json::to_string(&summary)?)
    }
    pub fn financial_pending(&self) -> bool {
        self.opening.version >= 2
            && self.orders.values().any(|o| {
                o.reconcile_needed || o.matched > o.executed.gross || o.discovery.pending()
            })
    }
}
