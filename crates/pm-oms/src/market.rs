//! LocalPolicy checks run before Prepared, using caller-supplied market/time facts.
//! The venue repeats them and retains the absolute cutoff through actual writes.
use pm_clock::Bounds;
use pm_types::{
    price_on_market_tick, InstrumentId, Intent, MarketMeta, OrderType, Price, Qty, UnixSeconds,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketRejection {
    Metadata,
    Closed,
    NotStarted,
    Deadline,
    Instrument,
    Tick,
    Size,
    Expiration,
}
pub const fn send_lead_ns(kind: OrderType) -> u64 {
    match kind {
        OrderType::Gtd => 125_000_000_000,
        OrderType::Gtc | OrderType::Fak | OrderType::Fok => 5_000_000_000,
    }
}
pub fn check_market_window(
    market: MarketMeta,
    bounds: Bounds,
    kind: OrderType,
) -> Result<(), MarketRejection> {
    market.validate().map_err(|_| MarketRejection::Metadata)?;
    if !market.active
        || !market.accepting
        || !market.order_book
        || market.closed
        || market.closed_at_ns.is_some()
    {
        return Err(MarketRejection::Closed);
    }
    if bounds.lower_ns < market.start_ns {
        return Err(MarketRejection::NotStarted);
    }
    bounds
        .permit_before(market.end_ns, send_lead_ns(kind))
        .map_err(|_| MarketRejection::Deadline)
}
pub fn check_market_terms(
    market: MarketMeta,
    instrument: InstrumentId,
    price: Price,
    size: Qty,
    kind: OrderType,
    expiration: UnixSeconds,
    bounds: Bounds,
) -> Result<(), MarketRejection> {
    check_market_window(market, bounds, kind)?;
    if instrument != market.instrument {
        return Err(MarketRejection::Instrument);
    }
    price_on_market_tick(price, market.tick).map_err(|_| MarketRejection::Tick)?;
    if size.micros() < market.minimum.micros() || size.validate_order_size().is_err() {
        return Err(MarketRejection::Size);
    }
    let expected = match kind {
        OrderType::Gtd => {
            if !market.end_ns.is_multiple_of(pm_clock::SECOND) {
                return Err(MarketRejection::Expiration);
            }
            market
                .end_ns
                .checked_div(pm_clock::SECOND)
                .and_then(|n| n.checked_add(60))
                .ok_or(MarketRejection::Expiration)?
        }
        OrderType::Gtc | OrderType::Fak | OrderType::Fok => 0,
    };
    if expiration.seconds() != expected {
        return Err(MarketRejection::Expiration);
    }
    Ok(())
}
pub fn check_market(
    intent: Intent,
    market: MarketMeta,
    bounds: Bounds,
) -> Result<(), MarketRejection> {
    let mut policy_size = intent.signed_shares();
    if let Some(budget) = intent.budget() {
        if budget.tick() != market.tick {
            return Err(MarketRejection::Tick);
        }
        // Market minimum is validated in whole 0.01 shares. Flooring only this
        // policy comparison preserves that threshold without rounding wire shares.
        policy_size = Qty::new(
            policy_size
                .micros()
                .checked_div(10_000)
                .and_then(|n| n.checked_mul(10_000))
                .ok_or(MarketRejection::Size)?,
        )
        .map_err(|_| MarketRejection::Size)?;
    }
    check_market_terms(
        market,
        intent.instrument(),
        intent.price(),
        policy_size,
        intent.order_type(),
        intent.expiration(),
        bounds,
    )
}
