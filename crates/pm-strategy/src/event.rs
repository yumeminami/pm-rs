//! Define explicit replay inputs. Receipt time drives matching and spot carries
//! its close time separately. Consumers reject invalid market data. Rejected:
//! deriving execution time from a wall clock inside core.
use crate::book::Book;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Asset {
    Btc,
    Eth,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct OutcomeId(pub u32);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct WindowId {
    pub asset: Asset,
    pub t0_s: u64,
    pub len_s: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TakerSide {
    Buy,
    Sell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WalletTag {
    Fvm,
    Dsp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Print {
    pub token: OutcomeId,
    pub at_ms: u64,
    pub side: TakerSide,
    pub price_pips: u32,
    pub size_micros: i64,
    pub wallet_tag: Option<WalletTag>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Window {
    pub id: WindowId,
    pub len_s: u32,
    pub up: OutcomeId,
    pub down: OutcomeId,
    pub fee_rate_ppm: u32,
    pub tick_pips: u32,
    pub min_size_micros: i64,
    pub k_micros: Option<i64>,
}

impl Window {
    pub fn other(self, token: OutcomeId) -> Option<OutcomeId> {
        if token == self.up {
            Some(self.down)
        } else if token == self.down {
            Some(self.up)
        } else {
            None
        }
    }
    pub fn time_ms(self, seconds: u64) -> Option<u64> {
        self.id.t0_s.checked_add(seconds)?.checked_mul(1000)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gap {
    Token(OutcomeId),
    Asset(Asset),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Venue {
    Coinbase,
    Hyperliquid,
    Binance,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StrikeSource {
    Gamma,
    Proxy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FeeSchedule {
    pub rate_ppm: u32,
    pub exponent: u32,
    pub taker_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    WindowOpen {
        at_ms: u64,
        window: Window,
    },
    StrikeKnown {
        at_ms: u64,
        window: WindowId,
        k_micros: i64,
        source: StrikeSource,
    },
    Book {
        at_ms: u64,
        token: OutcomeId,
        book: Book,
        fresh: bool,
    },
    Print(Print),
    BookVerified {
        token: OutcomeId,
        at_ms: u64,
    },
    VenueTrade {
        at_ms: u64,
        venue: Venue,
        asset: Asset,
        price_micros: i64,
    },
    ClockSkew {
        at_ms: u64,
        abs_skew_ms: u64,
    },
    Tick {
        at_ms: u64,
    },
    WindowResolved {
        at_ms: u64,
        window: WindowId,
        up_won: bool,
    },
    FeedGap {
        at_ms: u64,
        gap: Gap,
    },
    FeeSchedule {
        at_ms: u64,
        window: WindowId,
        rate_ppm: u32,
        exponent: u32,
        taker_only: bool,
    },
}

impl Event {
    pub fn at_ms(&self) -> u64 {
        match *self {
            Self::Print(print) => print.at_ms,
            Self::WindowOpen { at_ms, .. }
            | Self::StrikeKnown { at_ms, .. }
            | Self::Book { at_ms, .. }
            | Self::BookVerified { at_ms, .. }
            | Self::VenueTrade { at_ms, .. }
            | Self::Tick { at_ms }
            | Self::ClockSkew { at_ms, .. }
            | Self::WindowResolved { at_ms, .. }
            | Self::FeedGap { at_ms, .. }
            | Self::FeeSchedule { at_ms, .. } => at_ms,
        }
    }
}
