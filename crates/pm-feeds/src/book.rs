//! Recorded public input folds. Transport status is separate from replayed books.
//! See docs/MARKET_STREAM.md for scope, provenance and the no-sequence limitation.
use crate::{require, Error, Result};
use pm_types::{DepthBook, InstrumentId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const FRAME_LIMIT: usize = 128 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BookBinding {
    pub version: u8,
    pub provider: [u8; 32],
    pub condition: [u8; 32],
    pub instrument: [u8; 32],
}
impl BookBinding {
    pub fn validate(&self) -> Result<()> {
        require(
            [1, 2].contains(&self.version) && self.provider != [0; 32] && self.condition != [0; 32],
            "book binding",
        )?;
        InstrumentId::new(self.instrument).map_err(|_| Error::Field("book instrument"))?;
        Ok(())
    }
}
/// Validated facts in wire order; returned only after the whole frame succeeds.
/// Public trade side is raw venue side, not verified account execution evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarketFact {
    Snapshot {
        at: u64,
        bids: Vec<pm_types::BookLevel>,
        asks: Vec<pm_types::BookLevel>,
    },
    Changes {
        at: u64,
        updates: Vec<pm_types::BookUpdate>,
    },
    Tick {
        at: u64,
        pips: u32,
    },
    Trade {
        at: u64,
        side: pm_types::Side,
        price: pm_types::Price,
        size: Option<pm_types::Qty>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum StreamEvent {
    Connected {
        generation: u64,
    },
    Gap {
        generation: u64,
        reason: String,
    },
    Frame {
        generation: u64,
        sequence: u64,
        received_ns: u64,
        text: String,
    },
}
impl StreamEvent {
    pub fn generation(&self) -> u64 {
        match self {
            Self::Connected { generation }
            | Self::Gap { generation, .. }
            | Self::Frame { generation, .. } => *generation,
        }
    }

    pub fn is_price_change(&self) -> bool {
        matches!(self, Self::Frame { text, .. } if crate::book_parse::change_key(text).is_some())
    }

    pub fn continues_price_change(&self, next: &Self) -> bool {
        let (
            Self::Frame {
                generation,
                sequence,
                text,
                ..
            },
            Self::Frame {
                generation: next_generation,
                sequence: next_sequence,
                text: next_text,
                ..
            },
        ) = (self, next)
        else {
            return false;
        };
        *generation == *next_generation
            && sequence.checked_add(1) == Some(*next_sequence)
            && crate::book_parse::change_key(text)
                .is_some_and(|key| crate::book_parse::change_key(next_text) == Some(key))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LevelView {
    pub price_pips: u32,
    pub size_micros: i64,
}
fn level(value: Option<pm_types::BookLevel>) -> Option<LevelView> {
    value.map(|(p, q)| LevelView {
        price_pips: p.pips(),
        size_micros: q.micros(),
    })
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BookSummary {
    pub binding: BookBinding,
    pub generation: u64,
    pub sequence: u64,
    pub book_sequence: u64,
    pub received_ns: u64,
    pub connected: bool,
    pub snapshot_available: bool,
    pub fault: Option<String>,
    pub bids: usize,
    pub asks: usize,
    pub best_bid: Option<LevelView>,
    pub best_ask: Option<LevelView>,
    pub book_timestamp_ms: Option<u64>,
    pub book_sha256: [u8; 32],
    pub source_hash: Option<String>,
    pub tick_pips: Option<u32>,
    pub last_trade_pips: Option<u32>,
}
#[derive(Clone)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct BookTracker {
    pub(crate) trade_fees: Vec<Option<u32>>,
    pub binding: BookBinding,
    instrument_wire: ([u8; 32], Arc<str>),
    pub(crate) book: DepthBook,
    pub(crate) last_snapshot_ms: Option<u64>,
    atomic_price_changes: bool,
    pub(crate) source_hash: Option<String>,
    pub(crate) tick_pips: Option<u32>,
    pub(crate) last_trade: Option<(u64, u32)>,
    generation: u64,
    sequence: u64,
    book_sequence: u64,
    received_ns: u64,
    connected: bool,
    fault: Option<String>,
}
impl BookTracker {
    pub fn new(binding: BookBinding) -> Result<Self> {
        binding.validate()?;
        let instrument =
            InstrumentId::new(binding.instrument).map_err(|_| Error::Field("book instrument"))?;
        let mut text = [0; 78];
        let wire: Arc<str> = instrument
            .write_decimal(&mut text)
            .map_err(|_| Error::Field("book instrument"))?
            .into();
        Ok(Self {
            trade_fees: Vec::new(),
            instrument_wire: (binding.instrument, wire),
            binding,
            book: DepthBook::default(),
            last_snapshot_ms: None,
            atomic_price_changes: false,
            source_hash: None,
            tick_pips: None,
            last_trade: None,
            generation: 0,
            sequence: 0,
            book_sequence: 0,
            received_ns: 0,
            connected: false,
            fault: Some("snapshot-required".into()),
        })
    }
    /// Fee fields corresponding to Trade facts from the last delivery.
    pub fn trade_fees(&self) -> &[Option<u32>] {
        &self.trade_fees
    }
    pub(crate) fn matches_instrument(&self, asset: &str) -> Result<bool> {
        let (cached, wire) = &self.instrument_wire;
        if *cached != self.binding.instrument {
            return InstrumentId::from_decimal_str(asset)
                .map(|id| id.bytes() == self.binding.instrument)
                .map_err(|_| Error::Field("stream asset"));
        }
        if asset == wire.as_ref() {
            return Ok(true);
        }
        // The parser has already ruled out leading zeroes and excess length.
        // Unknown tokens still need the same decimal U256 validation.
        const MAX_INSTRUMENT: &str =
            "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        require(
            !asset.is_empty()
                && asset.bytes().all(|byte| byte.is_ascii_digit())
                && (asset.len() < MAX_INSTRUMENT.len() || asset <= MAX_INSTRUMENT),
            "stream asset",
        )?;
        Ok(false)
    }
    pub fn ready(&self) -> bool {
        self.connected && self.fault.is_none() && self.book.timestamp_ms().is_some()
    }
    pub(crate) fn cursor(&self) -> u64 {
        self.sequence
    }

    pub(crate) fn restore_depth(
        &mut self,
        depth: DepthBook,
        generation: u64,
        sequence: u64,
        receipt: u64,
        tick: Option<u32>,
    ) {
        self.invalidate("snapshot-required");
        self.generation = generation;
        self.sequence = sequence;
        self.book_sequence = sequence;
        self.received_ns = receipt;
        self.last_snapshot_ms = depth.timestamp_ms();
        self.book = depth;
        self.connected = true;
        self.fault = None;
        self.tick_pips = tick;
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Most recent validated tick size for this connection generation.
    pub fn tick_pips(&self) -> Option<u32> {
        self.tick_pips
    }
    /// Read-only validated depth for a strategy projection; mutations stay in apply.
    pub fn depth(&self) -> &DepthBook {
        &self.book
    }
    /// Includes the trade timestamp used to suppress older prints, which is not
    /// part of the legacy display summary. Existing summaries stay unchanged.
    pub fn state_digest(&self) -> Result<[u8; 32]> {
        let summary = self.summary()?;
        let bytes = if self.atomic_price_changes {
            serde_json::to_vec(&(summary, self.last_trade, self.last_snapshot_ms))
        } else {
            serde_json::to_vec(&(summary, self.last_trade))
        }
        .map_err(|_| Error::Field("book state digest"))?;
        Ok(pm_codec::sha256(&bytes))
    }
    pub(crate) fn observe_book(&mut self) {
        self.book_sequence = self.sequence;
    }
    pub fn summary(&self) -> Result<BookSummary> {
        let levels = |values: Vec<pm_types::BookLevel>| {
            values
                .into_iter()
                .map(|(p, q)| (p.pips(), q.micros()))
                .collect::<Vec<_>>()
        };
        let bids = levels(self.book.bids().collect());
        let asks = levels(self.book.asks().collect());
        let canonical = serde_json::to_vec(&(self.book.timestamp_ms(), &bids, &asks))
            .map_err(|_| Error::Field("book summary"))?;
        Ok(BookSummary {
            binding: self.binding.clone(),
            generation: self.generation,
            sequence: self.sequence,
            book_sequence: self.book_sequence,
            received_ns: self.received_ns,
            connected: self.connected,
            snapshot_available: self.ready(),
            fault: self.fault.clone(),
            bids: bids.len(),
            asks: asks.len(),
            best_bid: level(self.book.best_bid()),
            best_ask: level(self.book.best_ask()),
            book_timestamp_ms: self.book.timestamp_ms(),
            book_sha256: pm_codec::sha256(&canonical),
            source_hash: self.source_hash.clone(),
            tick_pips: self.tick_pips,
            last_trade_pips: self.last_trade.map(|(_, p)| p),
        })
    }
    fn invalidate(&mut self, reason: &str) {
        self.book = DepthBook::default();
        self.last_snapshot_ms = None;
        self.book_sequence = 0;
        self.source_hash = None;
        self.tick_pips = None;
        self.last_trade = None;
        self.fault = Some(reason.into());
    }
    pub fn apply(&mut self, event: &StreamEvent) -> Result<()> {
        self.apply_with_facts(event).map(|_| ())
    }
    pub fn apply_with_facts(&mut self, event: &StreamEvent) -> Result<Vec<MarketFact>> {
        self.apply_diagnosed(event).map(|(facts, _)| facts)
    }

    fn advance_frame(&mut self, event: &StreamEvent) -> Result<()> {
        let StreamEvent::Frame {
            generation,
            sequence,
            received_ns,
            text,
        } = event
        else {
            return Err(Error::Field("expected book frame"));
        };
        require(
            self.connected
                && *generation == self.generation
                && Some(*sequence) == self.sequence.checked_add(1)
                && *received_ns > 0
                && text.len() <= FRAME_LIMIT,
            "book receive sequence/bound",
        )?;
        self.sequence = *sequence;
        self.received_ns = *received_ns;
        Ok(())
    }

    fn parsed_frame(
        &mut self,
        result: Result<Vec<MarketFact>>,
    ) -> (Vec<MarketFact>, Option<&'static str>) {
        match result {
            Ok(facts) => {
                if self.book.timestamp_ms().is_some() {
                    self.fault = None;
                }
                (facts, None)
            }
            Err(Error::Field(reason) | Error::Transport(reason)) => {
                self.invalidate("invalid-market-message");
                (Vec::new(), Some(reason))
            }
        }
    }

    /// Publish the final depth of contiguous fragments of the same venue update.
    pub fn apply_change_group(
        &mut self,
        frames: &[StreamEvent],
    ) -> Result<(Vec<MarketFact>, Option<&'static str>)> {
        require(
            (1..=32).contains(&frames.len())
                && frames.iter().all(|frame| {
                    matches!(frame,
                    StreamEvent::Frame { received_ns, text, .. }
                        if *received_ns > 0 && text.len() <= FRAME_LIMIT)
                })
                && frames.windows(2).all(
                    |pair| matches!(pair, [left, right] if left.continues_price_change(right)),
                ),
            "book price change group",
        )?;
        self.trade_fees.clear();
        let mut texts = Vec::new();
        for event in frames {
            self.advance_frame(event)?;
            if let StreamEvent::Frame { text, .. } = event {
                texts.push(text.as_str());
            }
        }
        self.atomic_price_changes = true;
        let result = crate::book_parse::apply_change_group(self, &texts);
        Ok(self.parsed_frame(result))
    }

    /// Same fold and readiness contract, with a static parser fault for offline
    /// data-quality inspection. No peer strings or extra state enter the digest.
    pub fn apply_diagnosed(
        &mut self,
        event: &StreamEvent,
    ) -> Result<(Vec<MarketFact>, Option<&'static str>)> {
        self.trade_fees.clear();
        match event {
            StreamEvent::Connected { generation } => {
                require(*generation > self.generation, "book connection generation")?;
                self.generation = *generation;
                self.sequence = 0;
                self.received_ns = 0;
                self.connected = true;
                self.invalidate("snapshot-required");
            }
            StreamEvent::Gap { generation, reason } => {
                require(
                    *generation > 0
                        && *generation >= self.generation
                        && !reason.is_empty()
                        && reason.len() <= 64
                        && reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
                    "book gap",
                )?;
                if *generation != self.generation {
                    self.sequence = 0;
                }
                self.generation = *generation;
                self.connected = false;
                self.invalidate(reason);
            }
            StreamEvent::Frame { text, .. } => {
                self.advance_frame(event)?;
                // A failed frame fences all price and trade state, including
                // any changes made by earlier messages in that frame.
                let result = crate::book_parse::apply(self, text);
                return Ok(self.parsed_frame(result));
            }
        }
        Ok((Vec::new(), None))
    }
}
