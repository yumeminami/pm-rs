//! Build deterministic receipt-time fixtures. Every order enters through Pack.
//! Rejected: sleeps, hidden liquidity, and external feed dependencies.
#![allow(dead_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
use pm_strategy::{
    account::RecordKind,
    book::{Book, Level},
    fill::Fill,
    *,
};
use pm_types::Price;

pub const CASH: i64 = 10_000_000_000;
pub const UP: OutcomeId = OutcomeId(1);
pub const DOWN: OutcomeId = OutcomeId(2);
pub const W: WindowId = WindowId {
    asset: Asset::Btc,
    t0_s: 0,
    len_s: 300,
};
pub const FEE: FeeSchedule = FeeSchedule {
    rate_ppm: 10_000,
    exponent: 1,
    taker_only: true,
};
pub const REG: Registration = Registration {
    card_hash: [7; 32],
    registered_at_ms: 0,
    seq: 1,
};
pub type Batch = Vec<(StrategyId, Record)>;

pub fn account(id: StrategyId, risk: Option<RiskCard>) -> Account {
    let mut a = Account::new(id, CASH, 1000, risk).unwrap();
    a.registered = Some(REG);
    for asset in [Asset::Btc, Asset::Eth] {
        for horizon in [300, 900] {
            a.expect_fee(asset, horizon, FEE);
        }
    }
    a
}

pub fn pack(id: &str) -> Pack {
    strategy(strategies::by_id(id).unwrap())
}

pub fn strategy(signal: Box<dyn Strategy>) -> Pack {
    let a = account(signal.id(), None);
    Pack::new(vec![(signal, a)]).unwrap()
}

pub fn open(p: &mut Pack, at_ms: u64, id: WindowId, up: OutcomeId, down: OutcomeId) {
    p.apply(Event::WindowOpen {
        at_ms,
        window: Window {
            id,
            len_s: id.len_s,
            up,
            down,
            tick_pips: 100,
            fee_rate_ppm: FEE.rate_ppm,
            min_size_micros: 5_000_000,
            k_micros: None,
        },
    });
    fee(p, at_ms, id, FEE);
}

pub fn fee(p: &mut Pack, at_ms: u64, window: WindowId, fee: FeeSchedule) -> Batch {
    p.apply(Event::FeeSchedule {
        at_ms,
        window,
        rate_ppm: fee.rate_ppm,
        exponent: fee.exponent,
        taker_only: fee.taker_only,
    })
}

pub fn book(
    p: &mut Pack,
    at_ms: u64,
    token: OutcomeId,
    bids: &[(u32, i64)],
    asks: &[(u32, i64)],
) -> Batch {
    let levels = |v: &[(u32, i64)]| {
        v.iter()
            .map(|&(price, size)| Level {
                price: Price::new(price),
                size_micros: size * 1_000_000,
            })
            .collect()
    };
    p.apply(Event::Book {
        at_ms,
        token,
        fresh: true,
        book: Book::new(levels(bids), levels(asks)).unwrap(),
    })
}

pub fn both(p: &mut Pack, at: u64, bid: u32, ask: u32, depth: i64) {
    book(p, at, UP, &[(bid, depth)], &[(ask, depth)]);
    book(
        p,
        at,
        DOWN,
        &[(10_000 - ask, depth)],
        &[(10_000 - bid, depth)],
    );
}

pub fn print(
    p: &mut Pack,
    at_ms: u64,
    token: OutcomeId,
    side: TakerSide,
    price_pips: u32,
    shares: i64,
) -> Batch {
    p.apply(Event::Print(Print {
        token,
        at_ms,
        side,
        price_pips,
        size_micros: shares * 1_000_000,
        wallet_tag: None,
    }))
}

pub fn tick(p: &mut Pack, at_ms: u64) -> Batch {
    p.apply(Event::Tick { at_ms })
}

pub fn records(batch: &Batch) -> impl Iterator<Item = &RecordKind> {
    batch.iter().map(|(_, r)| &r.kind)
}

pub fn fills(batch: &Batch) -> impl Iterator<Item = &Fill> {
    records(batch).flat_map(|r| match r {
        RecordKind::Fill { levels, .. } => levels.as_slice(),
        _ => &[],
    })
}

pub fn state(p: &Pack) -> &Account {
    p.accounts().next().unwrap().1
}

pub fn venue(p: &mut Pack, at_ms: u64, asset: Asset, venue: Venue, price_micros: i64) -> Batch {
    p.apply(Event::VenueTrade {
        asset,
        at_ms,
        venue,
        price_micros,
    })
}

pub fn spot(p: &mut Pack, second: u64, asset: Asset, price: i64) -> Batch {
    let mut batch = venue(p, second * 1000, asset, Venue::Coinbase, price);
    batch.extend(venue(p, second * 1000, asset, Venue::Hyperliquid, price));
    batch
}

pub fn strike(
    p: &mut Pack,
    at_ms: u64,
    window: WindowId,
    k_micros: i64,
    source: StrikeSource,
) -> Batch {
    p.apply(Event::StrikeKnown {
        at_ms,
        window,
        k_micros,
        source,
    })
}

pub fn risk() -> RiskCard {
    RiskCard {
        dd_exempt: false,
        paper_stop_ppm: None,
        dd_throttle_ppm: 12_000,
        throttle_size_multiplier_ppm: 500_000,
        dd_stop_ppm: 25_000,
    }
}
