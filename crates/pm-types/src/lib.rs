//! Pure core owns Price, Qty, OrderKey and time values for deterministic replay.
//! Fixed-point arithmetic preserves exact units. Callers supply time explicitly.
//! PlaceOrder and CancelOrder distinguish the operations covered by SendPermit.
//! Reject invalid external values. Floating-point prices and ambient clocks would
//! make rounding or replay depend on the host. This layer must never perform I/O.
//!
//! See DESIGN.md §3, "Fixed-point types in pm-types (slice C)".

#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

extern crate alloc;

mod book;
pub use book::{BookError, BookLevel, BookUpdate, DepthBook, BOOK_SIDE_LIMIT};

mod budget;
mod decimal;
pub use budget::BuyBudget;
mod market;
pub use market::MarketMeta;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TypesError {
    Format,
    Precision,
    Overflow,
    OutOfRange,
    Zero,
    BadExpiration,
    BufferTooSmall,
    InvalidTransition,
    UnknownOrder,
}

pub enum PlaceOrder {}
pub enum CancelOrder {}

macro_rules! value {
    ($name:ident, $inner:ty, $getter:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
        #[cfg_attr(
            feature = "account-checkpoint",
            derive(serde::Serialize, serde::Deserialize)
        )]
        pub struct $name($inner);
        impl $name {
            pub fn $getter(self) -> $inner {
                self.0
            }
        }
    };
}
value!(Price, u32, pips);
value!(Qty, i64, micros);
value!(Micros, i64, micros);
value!(UnixSeconds, u64, seconds);
value!(InstrumentId, [u8; 32], bytes);
value!(RunId, u64, get);
value!(IntentId, u64, get);

impl Price {
    pub fn new(pips: u32) -> Self {
        Self(pips)
    }
    fn validate(self) -> Result<Self, TypesError> {
        if (1..=9999).contains(&self.pips()) {
            Ok(self)
        } else {
            Err(TypesError::OutOfRange)
        }
    }
}
impl Micros {
    pub fn new(micros: i64) -> Self {
        Self(micros)
    }
}
impl UnixSeconds {
    pub fn new(seconds: u64) -> Self {
        Self(seconds)
    }
}

macro_rules! positive {
    ($name:ident, $inner:ty) => {
        impl $name {
            pub fn new(value: $inner) -> Result<Self, TypesError> {
                if value > 0 {
                    Ok(Self(value))
                } else {
                    Err(TypesError::Zero)
                }
            }
        }
    };
}
positive!(Qty, i64);
positive!(RunId, u64);
positive!(IntentId, u64);

pub fn price_on_market_tick(price: Price, tick: Price) -> Result<(), TypesError> {
    if !price
        .validate()?
        .pips()
        .is_multiple_of(tick.validate()?.pips())
    {
        return Err(TypesError::Precision);
    }
    Ok(())
}

impl Qty {
    pub fn validate_order_size(self) -> Result<(), TypesError> {
        if self.micros() % 10_000 != 0 {
            return Err(TypesError::Precision);
        }
        Ok(())
    }
}

pub fn notional(price: Price, qty: Qty) -> Result<Micros, TypesError> {
    let product = i128::from(price.validate()?.pips())
        .checked_mul(i128::from(qty.micros()))
        .ok_or(TypesError::Overflow)?;
    if product % 10_000 != 0 {
        return Err(TypesError::Precision);
    }
    i64::try_from(product / 10_000)
        .map(Micros)
        .map_err(|_| TypesError::Overflow)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct OrderKey(RunId, u64);
impl OrderKey {
    pub fn new(run: RunId, local_counter: u64) -> Result<Self, TypesError> {
        if local_counter == 0 {
            return Err(TypesError::Zero);
        }
        Ok(Self(run, local_counter))
    }
    pub fn run(self) -> RunId {
        self.0
    }
    pub fn local_counter(self) -> u64 {
        self.1
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum Side {
    Buy,
    Sell,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum OrderType {
    Gtd,
    Fak,
    Fok,
    Gtc,
}
impl OrderType {
    pub const fn can_rest(self) -> bool {
        matches!(self, Self::Gtc | Self::Gtd)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct Intent {
    id: IntentId,
    instrument: InstrumentId,
    side: Side,
    price: Price,
    amount: OrderAmount,
    order_type: OrderType,
    expiration: UnixSeconds,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum OrderAmount {
    Shares(Qty),
    BuyBudget(BuyBudget),
}
macro_rules! getter {
    ($field:ident, $ty:ty) => {
        pub fn $field(self) -> $ty {
            self.$field
        }
    };
}
impl Intent {
    pub fn new(
        id: IntentId,
        instrument: InstrumentId,
        side: Side,
        price: Price,
        size: Qty,
        order_type: OrderType,
        expiration: UnixSeconds,
    ) -> Result<Self, TypesError> {
        price.validate()?;
        size.validate_order_size()?;
        if (order_type == OrderType::Gtd) != (expiration.seconds() > 0) {
            return Err(TypesError::BadExpiration);
        }
        Ok(Self {
            id,
            instrument,
            side,
            price,
            amount: OrderAmount::Shares(size),
            order_type,
            expiration,
        })
    }
    pub fn buy_budget(
        id: IntentId,
        instrument: InstrumentId,
        budget: BuyBudget,
        order_type: OrderType,
    ) -> Result<Self, TypesError> {
        if order_type.can_rest() {
            return Err(TypesError::BadExpiration);
        }
        Ok(Self {
            id,
            instrument,
            side: Side::Buy,
            price: budget.price(),
            amount: OrderAmount::BuyBudget(budget),
            order_type,
            expiration: UnixSeconds::new(0),
        })
    }
    /// Share target for Shares; minimum received shares for BuyBudget.
    pub fn signed_shares(self) -> Qty {
        match self.amount {
            OrderAmount::Shares(q) => q,
            OrderAmount::BuyBudget(b) => b.minimum_shares(),
        }
    }
    pub fn budget(self) -> Option<BuyBudget> {
        match self.amount {
            OrderAmount::Shares(_) => None,
            OrderAmount::BuyBudget(b) => Some(b),
        }
    }
    getter!(id, IntentId);
    getter!(instrument, InstrumentId);
    getter!(side, Side);
    getter!(price, Price);
    getter!(amount, OrderAmount);
    getter!(order_type, OrderType);
    getter!(expiration, UnixSeconds);
}
