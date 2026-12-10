//! Explicit cash units and SDK-compatible protected BUY rounding.
//! See docs/BUY_BUDGET.md. All intermediates fit checked i128; no floating point.
use crate::{price_on_market_tick, Micros, Price, Qty, TypesError};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct BuyBudget {
    cash: Micros,
    price: Price,
    tick: Price,
    minimum_shares: Qty,
}
impl BuyBudget {
    pub fn new(cash: Micros, price: Price, tick: Price) -> Result<Self, TypesError> {
        if cash.micros() <= 0 {
            return Err(TypesError::Zero);
        }
        if cash.micros() % 10_000 != 0 {
            return Err(TypesError::Precision);
        }
        price_on_market_tick(price, tick)?;
        let step: i128 = match tick.pips() {
            1000 => 1000,
            100 => 100,
            10 => 10,
            1 => 1,
            _ => return Err(TypesError::Precision),
        };
        let numerator = i128::from(cash.micros())
            .checked_mul(10_000)
            .ok_or(TypesError::Overflow)?;
        let divisor = i128::from(price.pips())
            .checked_mul(step)
            .ok_or(TypesError::Overflow)?;
        let shares = numerator
            .checked_div(divisor)
            .and_then(|n| n.checked_mul(step))
            .ok_or(TypesError::Overflow)?;
        let minimum_shares = Qty::new(i64::try_from(shares).map_err(|_| TypesError::Overflow)?)?;
        // Rounding shares down slightly raises the encoded price. It must not
        // cross the next finest supported ask, even if metadata later changes.
        let next_ask = i128::from(price.pips())
            .checked_add(1)
            .and_then(|n| n.checked_mul(shares))
            .ok_or(TypesError::Overflow)?;
        if numerator >= next_ask {
            return Err(TypesError::Precision);
        }
        Ok(Self {
            cash,
            price,
            tick,
            minimum_shares,
        })
    }
    pub fn cash(self) -> Micros {
        self.cash
    }
    pub fn price(self) -> Price {
        self.price
    }
    pub fn tick(self) -> Price {
        self.tick
    }
    pub fn minimum_shares(self) -> Qty {
        self.minimum_shares
    }
    /// Maximum gross cash at the signed ratio, rounded up by less than one micro.
    pub fn cash_limit(self, shares: Qty) -> Result<Micros, TypesError> {
        let denominator = i128::from(self.minimum_shares.micros());
        let rounded = i128::from(self.cash.micros())
            .checked_mul(i128::from(shares.micros()))
            .and_then(|n| n.checked_add(denominator))
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| n.checked_div(denominator))
            .ok_or(TypesError::Overflow)?;
        Ok(Micros::new(
            i64::try_from(rounded).map_err(|_| TypesError::Overflow)?,
        ))
    }
}
