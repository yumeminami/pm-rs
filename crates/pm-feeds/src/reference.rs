//! Validated public reference facts, independent of authentication secrets and I/O.
//! Per-channel sequences and per-series snapshot barriers prevent partial coverage.
mod parse;
pub use parse::{ReferenceParser, AUTH_RID, PING_RID};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub const REFERENCE_FRAME_LIMIT: usize = 65_536;
pub const REFERENCE_POINT_LIMIT: usize = 512;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceFault {
    Bound,
    Schema,
    Authentication,
    AuthUnavailable,
    Provider,
    Subscription,
    Sequence,
    Dropped,
    Snapshot,
    Precision,
    Causality,
    PeerPolicy,
}
type Result<T> = std::result::Result<T, ReferenceFault>;
fn check(ok: bool, fault: ReferenceFault) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(fault)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReferenceSymbol {
    #[serde(rename = "btcusd")]
    Btc,
    #[serde(rename = "ethusd")]
    Eth,
}
impl ReferenceSymbol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Btc => "btcusd",
            Self::Eth => "ethusd",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReferenceChannel {
    #[serde(rename = "price.crypto")]
    Spot,
    #[serde(rename = "price.crypto.twap")]
    Twap,
}
impl ReferenceChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spot => "price.crypto",
            Self::Twap => "price.crypto.twap",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferencePoint {
    pub at_ms: u64,
    pub exact: String,
    pub price_micros: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceFrame {
    pub channel: ReferenceChannel,
    pub symbol: ReferenceSymbol,
    pub sequence: u64,
    pub at_ms: u64,
    pub snapshot: bool,
    pub points: Vec<ReferencePoint>,
    pub raw_sha256: [u8; 32],
    pub raw_len: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReferenceFact {
    Authenticated,
    Subscribed {
        symbol: ReferenceSymbol,
        channel: ReferenceChannel,
    },
    Data {
        frame: ReferenceFrame,
    },
}
/// Decimal USD -> model micros, nearest/ties-even. Exact provider text is retained.
pub fn reference_micros(text: &str) -> Result<i64> {
    let micros = nonnegative_micros(text)?;
    check(micros > 0, ReferenceFault::Precision)?;
    Ok(micros)
}

pub(crate) fn nonnegative_micros(text: &str) -> Result<i64> {
    check(
        !text.is_empty() && text.len() <= 40,
        ReferenceFault::Precision,
    )?;
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    check(
        !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && frac.bytes().all(|b| b.is_ascii_digit())
            && (!text.contains('.') || !frac.is_empty()),
        ReferenceFault::Precision,
    )?;
    let mut n = 0i128;
    for b in whole.bytes() {
        n = n
            .checked_mul(10)
            .and_then(|n| n.checked_add(i128::from(b.checked_sub(b'0')?)))
            .ok_or(ReferenceFault::Precision)?;
    }
    for b in frac.bytes().chain(std::iter::repeat(b'0')).take(6) {
        n = n
            .checked_mul(10)
            .and_then(|n| n.checked_add(i128::from(b.checked_sub(b'0')?)))
            .ok_or(ReferenceFault::Precision)?;
    }
    let mut tail = frac.bytes().skip(6);
    if let Some(first) = tail.next() {
        if first > b'5' || (first == b'5' && (tail.any(|b| b != b'0') || n % 2 != 0)) {
            n = n.checked_add(1).ok_or(ReferenceFault::Precision)?;
        }
    }
    check(
        (0..=10_000_000_000_000).contains(&n),
        ReferenceFault::Precision,
    )?;
    i64::try_from(n).map_err(|_| ReferenceFault::Precision)
}
impl ReferenceFrame {
    pub fn validate(&self, now_ms: u64) -> Result<()> {
        check(
            self.raw_len > 0
                && usize::try_from(self.raw_len).is_ok_and(|n| n <= REFERENCE_FRAME_LIMIT)
                && self.points.len() <= REFERENCE_POINT_LIMIT
                && (self.snapshot || self.points.len() == 1),
            ReferenceFault::Bound,
        )?;
        check(
            self.sequence > 0 && self.at_ms > 0 && self.at_ms <= now_ms,
            ReferenceFault::Causality,
        )?;
        for p in &self.points {
            check(p.at_ms > 0 && p.at_ms <= now_ms, ReferenceFault::Causality)?;
            check(
                reference_micros(&p.exact)? == p.price_micros,
                ReferenceFault::Precision,
            )?;
        }
        Ok(())
    }
}
#[derive(Clone)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct ReferenceTracker {
    symbols: BTreeSet<ReferenceSymbol>,
    authenticated: bool,
    subscribed: BTreeSet<(ReferenceSymbol, ReferenceChannel)>,
    snapshots: BTreeSet<(ReferenceSymbol, ReferenceChannel)>,
    sequences: BTreeMap<ReferenceChannel, u64>,
}
impl ReferenceTracker {
    pub fn new(symbols: &[ReferenceSymbol]) -> Result<Self> {
        let set: BTreeSet<_> = symbols.iter().copied().collect();
        check(
            !set.is_empty() && set.len() <= 2 && set.len() == symbols.len(),
            ReferenceFault::Subscription,
        )?;
        Ok(Self {
            symbols: set,
            authenticated: false,
            subscribed: BTreeSet::new(),
            snapshots: BTreeSet::new(),
            sequences: BTreeMap::new(),
        })
    }
    pub fn ready(&self) -> bool {
        self.symbols.iter().all(|s| {
            [ReferenceChannel::Spot, ReferenceChannel::Twap]
                .iter()
                .all(|c| self.snapshots.contains(&(*s, *c)))
        })
    }
    pub fn apply(&mut self, fact: &ReferenceFact, now_ms: u64) -> Result<()> {
        let mut next = self.clone();
        match fact {
            ReferenceFact::Authenticated => {
                check(!next.authenticated, ReferenceFault::Authentication)?;
                next.authenticated = true;
            }
            ReferenceFact::Subscribed { symbol, channel } => {
                check(
                    next.authenticated
                        && next.symbols.contains(symbol)
                        && next.subscribed.insert((*symbol, *channel)),
                    ReferenceFault::Subscription,
                )?;
            }
            ReferenceFact::Data { frame } => {
                frame.validate(now_ms)?;
                let key = (frame.symbol, frame.channel);
                check(
                    next.authenticated && next.subscribed.contains(&key),
                    ReferenceFault::Subscription,
                )?;
                check(
                    Some(frame.sequence)
                        == next
                            .sequences
                            .get(&frame.channel)
                            .copied()
                            .unwrap_or(0)
                            .checked_add(1),
                    ReferenceFault::Sequence,
                )?;
                if frame.snapshot {
                    check(next.snapshots.insert(key), ReferenceFault::Snapshot)?;
                } else {
                    check(next.snapshots.contains(&key), ReferenceFault::Snapshot)?;
                }
                next.sequences.insert(frame.channel, frame.sequence);
            }
        }
        *self = next;
        Ok(())
    }
    pub fn state_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(&(
            &self.symbols,
            self.authenticated,
            &self.subscribed,
            &self.snapshots,
            &self.sequences,
        ))
        .map_err(|_| ReferenceFault::Schema)
    }
}
