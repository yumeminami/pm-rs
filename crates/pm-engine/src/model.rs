//! Account folds use checked integer units. Reservations cover all active orders,
//! and a journaled cumulative fill advances balances only by its unbooked delta.
use crate::{require, Error, Result};
use pm_ledger::Ledger;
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
    pub size: String,
    pub order_type: String,
    pub expiration: u64,
    pub salt: u64,
    pub timestamp_ms: u64,
}
impl Input {
    pub fn intent(&self) -> Result<Intent> {
        Ok(Intent::new(
            IntentId::new(self.id)?,
            InstrumentId::from_decimal_str(&self.token)?,
            match self.side.as_str() {
                "BUY" => Side::Buy,
                "SELL" => Side::Sell,
                _ => return Err(Error::Invalid("side")),
            },
            Price::from_decimal_str(&self.price)?,
            Qty::from_decimal_str(&self.size)?,
            match self.order_type.as_str() {
                "GTD" => OrderType::Gtd,
                "FAK" => OrderType::Fak,
                "FOK" => OrderType::Fok,
                _ => return Err(Error::Invalid("order type")),
            },
            UnixSeconds::new(self.expiration),
        )?)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    pub version: u8,
    pub cash: i64,
    pub token: String,
    pub tick: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub response_seq: u64,
    pub id: u64,
    pub state: String,
    pub matched: i64,
    pub alarm: bool,
}

pub struct Order {
    pub input: Input,
    pub intent: Intent,
    pub hash: [u8; 32],
    pub state: OrderState,
    pub reservation: Option<Reservation>,
    pub matched: i64,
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
}

pub struct Account {
    pub opening: Opening,
    pub ledger: Ledger,
    pub orders: BTreeMap<u64, Order>,
    pub alarm: bool,
}
impl Account {
    pub fn new(opening: Opening) -> Result<Self> {
        require(opening.version == 1, "unsupported engine version")?;
        InstrumentId::from_decimal_str(&opening.token)?;
        Price::from_decimal_str(&opening.tick)?;
        Ok(Self {
            ledger: Ledger::new(Micros::new(opening.cash))?,
            opening,
            orders: BTreeMap::new(),
            alarm: false,
        })
    }
    pub fn available(&self) -> Result<(i64, i64)> {
        let (mut cash, mut shares) = (
            self.ledger.cash().micros(),
            self.ledger.inventory().map_or(0, Qty::micros),
        );
        for order in self.orders.values() {
            match order.held() {
                Hold::Cash(n) => cash = cash.checked_sub(n.micros()).ok_or(TypesError::Overflow)?,
                Hold::Shares(n) => {
                    shares = shares
                        .checked_sub(n.map_or(0, Qty::micros))
                        .ok_or(TypesError::Overflow)?
                }
            }
        }
        require(cash >= 0 && shares >= 0, "negative available balance")?;
        Ok((cash, shares))
    }
    pub fn reserve(&self, input: &Input) -> Result<Reservation> {
        require(!self.orders.contains_key(&input.id), "duplicate intent")?;
        let intent = input.intent()?;
        price_on_market_tick(intent.price(), Price::from_decimal_str(&self.opening.tick)?)?;
        require(
            intent.instrument() == InstrumentId::from_decimal_str(&self.opening.token)?,
            "different instrument",
        )?;
        let reservation = match pm_risk::reserve(&intent) {
            RiskDecision::Reserved(r) => r,
            RiskDecision::Rejected(e) => return Err(e.into()),
        };
        let (cash, shares) = self.available()?;
        require(
            match reservation.held() {
                Hold::Cash(n) => cash >= n.micros(),
                Hold::Shares(n) => shares >= n.map_or(0, Qty::micros),
            },
            "insufficient available funds",
        )?;
        Ok(reservation)
    }
    pub fn prepared(&mut self, input: Input, hash: [u8; 32]) -> Result<()> {
        let reservation = self.reserve(&input)?;
        let intent = input.intent()?;
        self.orders.insert(
            input.id,
            Order {
                input,
                intent,
                hash,
                state: OrderState::Unknown,
                reservation: Some(reservation),
                matched: 0,
            },
        );
        Ok(())
    }
    pub fn observe(&mut self, observation: &Observation) -> Result<()> {
        let order = self
            .orders
            .get_mut(&observation.id)
            .ok_or(Error::Invalid("unknown intent"))?;
        require(
            observation.matched >= order.matched
                && observation.matched <= order.intent.size().micros(),
            "bad cumulative fill",
        )?;
        let delta = observation
            .matched
            .checked_sub(order.matched)
            .ok_or(TypesError::Overflow)?;
        if delta > 0 {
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
        self.alarm |= observation.alarm;
        self.available()?;
        Ok(())
    }
    pub fn summary(&self, placement_hold: bool) -> Result<String> {
        let (cash, shares) = self.available()?;
        let alarm = self.alarm
            || placement_hold
            || self
                .orders
                .values()
                .any(|order| order.state == OrderState::UnknownHeld);
        let orders: Vec<_> = self.orders.values().map(|o| serde_json::json!({
            "id": o.input.id, "hash": format!("0x{}", hex::encode(o.hash)), "state": format!("{:?}", o.state),
            "matched_micros": o.matched, "held": match o.held() { Hold::Cash(n) => n.micros(), Hold::Shares(n) => n.map_or(0, Qty::micros) }
        })).collect();
        Ok(serde_json::to_string(
            &serde_json::json!({ "mode": "loopback", "cash_micros": self.ledger.cash().micros(),
            "inventory_micros": self.ledger.inventory().map_or(0, Qty::micros), "available_cash_micros": cash,
            "available_shares_micros": shares, "placement_hold": placement_hold, "alarm": alarm, "orders": orders }),
        )?)
    }
}
