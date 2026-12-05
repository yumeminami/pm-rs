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
pub struct TokenId(pub u32);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct WindowId {
    pub asset: Asset,
    pub t0_s: u64,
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
    pub token: TokenId,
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
    pub up: TokenId,
    pub down: TokenId,
    pub fee_rate_ppm: u32,
    pub tick_pips: u32,
    pub min_size_micros: i64,
    pub k_micros: Option<i64>,
}

impl Window {
    pub fn other(self, token: TokenId) -> Option<TokenId> {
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
    Token(TokenId),
    Asset(Asset),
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
    },
    Book {
        at_ms: u64,
        token: TokenId,
        book: Book,
    },
    Print(Print),
    Spot {
        at_ms: u64,
        close_ms: u64,
        asset: Asset,
        price_micros: i64,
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
    FeeMismatch {
        at_ms: u64,
        window: WindowId,
        observed_ppm: u32,
        configured_ppm: u32,
    },
}

impl Event {
    pub fn at_ms(&self) -> u64 {
        match *self {
            Self::Print(print) => print.at_ms,
            Self::WindowOpen { at_ms, .. }
            | Self::StrikeKnown { at_ms, .. }
            | Self::Book { at_ms, .. }
            | Self::Spot { at_ms, .. }
            | Self::Tick { at_ms }
            | Self::WindowResolved { at_ms, .. }
            | Self::FeedGap { at_ms, .. }
            | Self::FeeMismatch { at_ms, .. } => at_ms,
        }
    }
}
