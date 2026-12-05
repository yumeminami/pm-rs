//! Immutable public source bindings and normalized metadata, never send authority.
use crate::{require, Error, Result};
use pm_types::{InstrumentId, MarketMeta, Price, Qty};
use serde::{Deserialize, Serialize};

pub const BODY_LIMIT: usize = 131_072;
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Route {
    Ctf,
    NegRiskCtf,
    PositionManager,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MarketFault {
    Transport,
    Bound,
    Http,
    Parse,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketBinding {
    pub version: u8,
    pub origin: String,
    pub market_id: String,
    pub outcome: String,
    pub instrument: [u8; 32],
    pub policy_sha256: [u8; 32],
}
impl MarketBinding {
    pub fn new(origin: &str, market_id: &str, outcome: &str, instrument: [u8; 32]) -> Result<Self> {
        let endpoint = crate::http::Endpoint::parse(origin)?;
        require(
            market_id.len() <= 20
                && !market_id.starts_with('0')
                && market_id.bytes().all(|b| b.is_ascii_digit())
                && market_id.parse::<u64>().is_ok_and(|n| n > 0),
            "market id",
        )?;
        require(
            !outcome.is_empty()
                && outcome.len() <= 64
                && outcome.is_ascii()
                && !outcome.bytes().any(|b| b.is_ascii_control()),
            "outcome name",
        )?;
        InstrumentId::new(instrument).map_err(|_| Error::Field("instrument"))?;
        let policy = serde_json::json!({"version":1,"path":"/markets/{id}","body_limit":BODY_LIMIT,
            "connect_seconds":2,"call_seconds":3,"window_seconds":300,"families":["btc","eth"],
            "clock_age_seconds":30,"send_lead_seconds":5,"gtd_lead_seconds":125,"expiration_buffer_seconds":60});
        Ok(Self {
            version: 1,
            origin: endpoint.origin,
            market_id: market_id.into(),
            outcome: outcome.into(),
            instrument,
            policy_sha256: pm_codec::sha256(
                &serde_json::to_vec(&policy).map_err(|_| Error::Field("market policy"))?,
            ),
        })
    }
    pub fn validate(&self) -> Result<()> {
        require(
            *self
                == Self::new(
                    &self.origin,
                    &self.market_id,
                    &self.outcome,
                    self.instrument,
                )?,
            "market binding",
        )
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketData {
    pub id: String,
    pub slug: String,
    pub condition: [u8; 32],
    pub route: Route,
    pub labels: [String; 2],
    pub instruments: [[u8; 32]; 2],
    pub prices_micros: [u64; 2],
    pub selected: u8,
    pub tick_pips: u32,
    pub minimum_micros: i64,
    pub start_ns: Option<u64>,
    pub end_ns: u64,
    pub closed_at_ns: Option<u64>,
    pub active: bool,
    pub accepting: bool,
    pub order_book: bool,
    pub closed: bool,
}
impl MarketData {
    pub fn validate(&self, binding: &MarketBinding) -> Result<()> {
        binding.validate()?;
        let index = usize::from(self.selected);
        require(
            self.id == binding.market_id
                && self.labels.get(index) == Some(&binding.outcome)
                && self.instruments.get(index) == Some(&binding.instrument),
            "market selection",
        )?;
        require(
            self.slug.len() <= 160
                && !self.slug.is_empty()
                && self
                    .slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && self.condition != [0; 32]
                && self.end_ns > 0
                && self.closed_at_ns != Some(0),
            "market identity/time",
        )?;
        require(
            self.labels[0] != self.labels[1]
                && self.instruments[0] != self.instruments[1]
                && self.labels.iter().all(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.is_ascii()
                        && !s.bytes().any(|b| b.is_ascii_control())
                })
                && self.prices_micros.iter().all(|p| *p <= 1_000_000),
            "market outcomes",
        )?;
        for id in self.instruments {
            InstrumentId::new(id).map_err(|_| Error::Field("outcome instrument"))?;
        }
        require(matches!(self.tick_pips, 1 | 10 | 100 | 1000), "market tick")?;
        Qty::new(self.minimum_micros)
            .and_then(Qty::validate_order_size)
            .map_err(|_| Error::Field("market minimum"))?;
        require(
            self.start_ns == window_start(&self.slug),
            "market window projection",
        )
    }
    pub fn core(&self, binding: &MarketBinding) -> Result<MarketMeta> {
        self.validate(binding)?;
        let start_ns = self
            .start_ns
            .ok_or(Error::Field("unsupported market family"))?;
        require(
            window_duration(&self.slug)
                .and_then(|duration| start_ns.checked_add(duration.checked_mul(1_000_000_000)?))
                == Some(self.end_ns)
                && self.labels.iter().any(|s| s == "Up")
                && self.labels.iter().any(|s| s == "Down"),
            "unsupported market window",
        )?;
        let market = MarketMeta {
            instrument: InstrumentId::new(binding.instrument)
                .map_err(|_| Error::Field("market instrument"))?,
            tick: Price::new(self.tick_pips),
            minimum: Qty::new(self.minimum_micros).map_err(|_| Error::Field("market minimum"))?,
            start_ns,
            end_ns: self.end_ns,
            closed_at_ns: self.closed_at_ns,
            active: self.active,
            accepting: self.accepting,
            order_book: self.order_book,
            closed: self.closed,
        };
        market
            .validate()
            .map_err(|_| Error::Field("market rules"))?;
        Ok(market)
    }
}
pub(crate) fn window_start(slug: &str) -> Option<u64> {
    let (duration, value) = window_parts(slug)?;
    if value.is_empty() || value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = value.parse::<u64>().ok()?;
    if !seconds.is_multiple_of(duration) {
        return None;
    }
    seconds.checked_mul(1_000_000_000)
}
fn window_parts(slug: &str) -> Option<(u64, &str)> {
    let suffix = slug
        .strip_prefix("btc-updown-")
        .or_else(|| slug.strip_prefix("eth-updown-"))?;
    suffix
        .strip_prefix("5m-")
        .map(|s| (300, s))
        .or_else(|| suffix.strip_prefix("15m-").map(|s| (900, s)))
}
fn window_duration(slug: &str) -> Option<u64> {
    window_parts(slug).map(|(duration, _)| duration)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketObservation {
    pub status: u16,
    pub length: usize,
    pub sha256: [u8; 32],
    pub data: Option<MarketData>,
    pub fault: Option<MarketFault>,
}
impl MarketObservation {
    pub fn validate(&self, binding: &MarketBinding) -> Result<()> {
        binding.validate()?;
        require(
            self.length <= BODY_LIMIT && self.sha256 != [0; 32],
            "market response proof",
        )?;
        match (&self.data, self.fault) {
            (Some(data), None) => {
                require(
                    self.status == 200 && self.length > 0,
                    "market success proof",
                )?;
                data.validate(binding)
            }
            (None, Some(fault)) => require(
                match fault {
                    MarketFault::Transport | MarketFault::Bound => {
                        self.status == 0 && self.length == 0 && self.sha256 == pm_codec::sha256(&[])
                    }
                    MarketFault::Http => (100..=599).contains(&self.status) && self.status != 200,
                    MarketFault::Parse => self.status == 200,
                },
                "market failure proof",
            ),
            _ => Err(Error::Field("market response shape")),
        }
    }
}
