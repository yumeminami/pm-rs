//! Decode replay observations at the program boundary. Invalid books fail before
//! dispatch. Rejected: a serialization dependency in the strategy core.
use crate::runner::GapCause;
use serde::{Deserialize, Serialize};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Asset {
    Btc,
    Eth,
}
impl From<pm_strategy::Asset> for Asset {
    fn from(value: pm_strategy::Asset) -> Self {
        match value {
            pm_strategy::Asset::Btc => Asset::Btc,
            pm_strategy::Asset::Eth => Asset::Eth,
        }
    }
}
impl From<Asset> for pm_strategy::Asset {
    fn from(value: Asset) -> Self {
        match value {
            Asset::Btc => pm_strategy::Asset::Btc,
            Asset::Eth => pm_strategy::Asset::Eth,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct OutcomeId(pub u32);
impl From<pm_strategy::OutcomeId> for OutcomeId {
    fn from(value: pm_strategy::OutcomeId) -> Self {
        OutcomeId(value.0)
    }
}
impl From<OutcomeId> for pm_strategy::OutcomeId {
    fn from(value: OutcomeId) -> Self {
        pm_strategy::OutcomeId(value.0)
    }
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowId {
    pub asset: Asset,
    pub t0_s: u64,
    pub len_s: u32,
}
impl From<pm_strategy::WindowId> for WindowId {
    fn from(value: pm_strategy::WindowId) -> Self {
        let pm_strategy::WindowId { asset, t0_s, len_s } = value;
        WindowId {
            asset: asset.into(),
            t0_s,
            len_s,
        }
    }
}
impl From<WindowId> for pm_strategy::WindowId {
    fn from(value: WindowId) -> Self {
        let WindowId { asset, t0_s, len_s } = value;
        pm_strategy::WindowId {
            asset: asset.into(),
            t0_s,
            len_s,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum TakerSide {
    Buy,
    Sell,
}
impl From<TakerSide> for pm_strategy::TakerSide {
    fn from(value: TakerSide) -> Self {
        match value {
            TakerSide::Buy => pm_strategy::TakerSide::Buy,
            TakerSide::Sell => pm_strategy::TakerSide::Sell,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum WalletTag {
    Fvm,
    Dsp,
}
impl From<WalletTag> for pm_strategy::WalletTag {
    fn from(value: WalletTag) -> Self {
        match value {
            WalletTag::Fvm => pm_strategy::WalletTag::Fvm,
            WalletTag::Dsp => pm_strategy::WalletTag::Dsp,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Print {
    pub token: OutcomeId,
    pub at_ms: u64,
    pub side: TakerSide,
    pub price_pips: u32,
    pub size_micros: i64,
    pub wallet_tag: Option<WalletTag>,
}
impl From<Print> for pm_strategy::Print {
    fn from(value: Print) -> Self {
        let Print {
            token,
            at_ms,
            side,
            price_pips,
            size_micros,
            wallet_tag,
        } = value;
        pm_strategy::Print {
            token: token.into(),
            at_ms,
            side: side.into(),
            price_pips,
            size_micros,
            wallet_tag: wallet_tag.map(Into::into),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
impl From<Window> for pm_strategy::Window {
    fn from(value: Window) -> Self {
        let Window {
            id,
            len_s,
            up,
            down,
            fee_rate_ppm,
            tick_pips,
            min_size_micros,
            k_micros,
        } = value;
        pm_strategy::Window {
            id: id.into(),
            len_s,
            up: up.into(),
            down: down.into(),
            fee_rate_ppm,
            tick_pips,
            min_size_micros,
            k_micros,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Gap {
    Token(OutcomeId),
    Asset(Asset),
}
impl From<Gap> for pm_strategy::Gap {
    fn from(value: Gap) -> Self {
        match value {
            Gap::Token(item) => pm_strategy::Gap::Token(item.into()),
            Gap::Asset(item) => pm_strategy::Gap::Asset(item.into()),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Venue {
    Coinbase,
    Hyperliquid,
    Binance,
}
impl From<pm_strategy::Venue> for Venue {
    fn from(value: pm_strategy::Venue) -> Self {
        match value {
            pm_strategy::Venue::Coinbase => Venue::Coinbase,
            pm_strategy::Venue::Hyperliquid => Venue::Hyperliquid,
            pm_strategy::Venue::Binance => Venue::Binance,
        }
    }
}
impl From<Venue> for pm_strategy::Venue {
    fn from(value: Venue) -> Self {
        match value {
            Venue::Coinbase => pm_strategy::Venue::Coinbase,
            Venue::Hyperliquid => pm_strategy::Venue::Hyperliquid,
            Venue::Binance => pm_strategy::Venue::Binance,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum StrikeSource {
    Gamma,
    Proxy,
}
impl From<pm_strategy::StrikeSource> for StrikeSource {
    fn from(value: pm_strategy::StrikeSource) -> Self {
        match value {
            pm_strategy::StrikeSource::Gamma => StrikeSource::Gamma,
            pm_strategy::StrikeSource::Proxy => StrikeSource::Proxy,
        }
    }
}
impl From<StrikeSource> for pm_strategy::StrikeSource {
    fn from(value: StrikeSource) -> Self {
        match value {
            StrikeSource::Gamma => pm_strategy::StrikeSource::Gamma,
            StrikeSource::Proxy => pm_strategy::StrikeSource::Proxy,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeeSchedule {
    pub rate_ppm: u32,
    pub exponent: u32,
    pub taker_only: bool,
}
impl From<pm_strategy::FeeSchedule> for FeeSchedule {
    fn from(value: pm_strategy::FeeSchedule) -> Self {
        let pm_strategy::FeeSchedule {
            rate_ppm,
            exponent,
            taker_only,
        } = value;
        FeeSchedule {
            rate_ppm,
            exponent,
            taker_only,
        }
    }
}
impl From<FeeSchedule> for pm_strategy::FeeSchedule {
    fn from(value: FeeSchedule) -> Self {
        let FeeSchedule {
            rate_ppm,
            exponent,
            taker_only,
        } = value;
        pm_strategy::FeeSchedule {
            rate_ppm,
            exponent,
            taker_only,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Level {
    pub price: u32,
    pub size_micros: i64,
}
impl From<pm_strategy::book::Level> for Level {
    fn from(value: pm_strategy::book::Level) -> Self {
        let pm_strategy::book::Level { price, size_micros } = value;
        Level {
            price: price.pips(),
            size_micros,
        }
    }
}
impl From<Level> for pm_strategy::book::Level {
    fn from(value: Level) -> Self {
        let Level { price, size_micros } = value;
        pm_strategy::book::Level {
            price: pm_types::Price::new(price),
            size_micros,
        }
    }
}
#[derive(Deserialize)]
#[serde(tag = "kind")]
#[serde(deny_unknown_fields)]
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
        gap_cause: Option<GapCause>,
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
    pub fn gap_cause(&self) -> Option<GapCause> {
        if let Self::FeedGap { gap_cause, .. } = self {
            *gap_cause
        } else {
            None
        }
    }
    pub fn into_core(self) -> Option<pm_strategy::Event> {
        let value = self;
        Some(match value {
            Event::WindowOpen { at_ms, window } => pm_strategy::Event::WindowOpen {
                at_ms,
                window: window.into(),
            },
            Event::StrikeKnown {
                at_ms,
                window,
                k_micros,
                source,
            } => pm_strategy::Event::StrikeKnown {
                at_ms,
                window: window.into(),
                k_micros,
                source: source.into(),
            },
            Event::Book {
                at_ms,
                token,
                book,
                fresh,
            } => pm_strategy::Event::Book {
                at_ms,
                token: token.into(),
                book: pm_strategy::book::Book::new(
                    book.bids.into_iter().map(Into::into).collect(),
                    book.asks.into_iter().map(Into::into).collect(),
                )?,
                fresh,
            },
            Event::Print(item) => pm_strategy::Event::Print(item.into()),
            Event::BookVerified { token, at_ms } => pm_strategy::Event::BookVerified {
                token: token.into(),
                at_ms,
            },
            Event::VenueTrade {
                at_ms,
                venue,
                asset,
                price_micros,
            } => pm_strategy::Event::VenueTrade {
                at_ms,
                venue: venue.into(),
                asset: asset.into(),
                price_micros,
            },
            Event::ClockSkew { at_ms, abs_skew_ms } => {
                pm_strategy::Event::ClockSkew { at_ms, abs_skew_ms }
            }
            Event::Tick { at_ms } => pm_strategy::Event::Tick { at_ms },
            Event::WindowResolved {
                at_ms,
                window,
                up_won,
            } => pm_strategy::Event::WindowResolved {
                at_ms,
                window: window.into(),
                up_won,
            },
            Event::FeedGap { at_ms, gap, .. } => pm_strategy::Event::FeedGap {
                at_ms,
                gap: gap.into(),
            },
            Event::FeeSchedule {
                at_ms,
                window,
                rate_ppm,
                exponent,
                taker_only,
            } => pm_strategy::Event::FeeSchedule {
                at_ms,
                window: window.into(),
                rate_ppm,
                exponent,
                taker_only,
            },
        })
    }
}
