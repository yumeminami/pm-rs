//! Public market lifecycle facts. Indexer results are not chain finality proofs.
use crate::{
    http, market::window_start, parse, require, Error, MarketBinding, MarketData, MarketFault,
    Result, BODY_LIMIT,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LifecycleRequest {
    Discover { slug: String },
    Resolve { condition: [u8; 32] },
}
impl LifecycleRequest {
    pub fn path(&self) -> Result<String> {
        match self {
            Self::Discover { slug } => {
                require(
                    slug.len() <= 64 && window_start(slug).is_some(),
                    "discovery slug",
                )?;
                Ok(format!("/markets/slug/{slug}"))
            }
            Self::Resolve { condition } => {
                require(*condition != [0; 32], "resolution condition")?;
                Ok(format!(
                    "/v2/resolutions?condition=0x{}",
                    hex::encode(condition)
                ))
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleReply {
    pub request: LifecycleRequest,
    pub status: u16,
    pub body: String,
    pub fault: Option<MarketFault>,
}
impl LifecycleReply {
    pub fn validate(&self) -> Result<()> {
        self.request.path()?;
        require(
            self.body.len() <= BODY_LIMIT && self.status <= 599,
            "lifecycle reply bound",
        )?;
        require(
            self.fault.is_some() || self.status >= 100,
            "lifecycle reply status",
        )
    }
}
pub struct LifecycleClient {
    gamma: http::Endpoint,
    data: http::Endpoint,
    proxy: Option<crate::stream_proxy::Proxy>,
}
impl LifecycleClient {
    pub fn new(gamma: &str, data: &str) -> Result<Self> {
        Self::with_proxy(gamma, data, None)
    }
    /// Optional numeric-loopback CONNECT proxy, for the fixed HTTPS origins only.
    /// TLS still authenticates the public origin; environment proxies are ignored.
    pub fn with_proxy(gamma: &str, data: &str, proxy: Option<&str>) -> Result<Self> {
        let gamma = http::Endpoint::parse(gamma)?;
        let data = http::Endpoint::parse_data(data)?;
        require(
            proxy.is_none() || (gamma.tls && data.tls),
            "lifecycle proxy requires TLS",
        )?;
        Ok(Self {
            gamma,
            data,
            proxy: proxy.map(crate::stream_proxy::Proxy::parse).transpose()?,
        })
    }
    pub fn origins(&self) -> (&str, &str) {
        (&self.gamma.origin, &self.data.origin)
    }
    pub fn read(&self, request: LifecycleRequest) -> Result<LifecycleReply> {
        let path = request.path()?;
        let endpoint = match request {
            LifecycleRequest::Discover { .. } => &self.gamma,
            LifecycleRequest::Resolve { .. } => &self.data,
        };
        let (status, body, fault) =
            match http::fetch_path_proxy(endpoint, &path, self.proxy.as_ref()) {
                Ok(r) => match String::from_utf8(r.body) {
                    Ok(body) => (r.status, body, None),
                    Err(_) => (r.status, String::new(), Some(MarketFault::Parse)),
                },
                Err(Error::Transport("body bound/read")) => {
                    (0, String::new(), Some(MarketFault::Bound))
                }
                Err(_) => (0, String::new(), Some(MarketFault::Transport)),
            };
        Ok(LifecycleReply {
            request,
            status,
            body,
            fault,
        })
    }
}
pub fn discover_market(body: &[u8], origin: &str, slug: &str) -> Result<MarketData> {
    LifecycleRequest::Discover { slug: slug.into() }.path()?;
    let data = parse::decode(body, "Up")?;
    let binding = MarketBinding::new(
        origin,
        &data.id,
        "Up",
        *data
            .instruments
            .get(usize::from(data.selected))
            .ok_or(Error::Field("discovery selection"))?,
    )?;
    data.validate(&binding)?;
    data.core(&binding)?;
    require(data.slug == slug, "discovery wrong window")?;
    Ok(data)
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub condition: [u8; 32],
    pub payouts_micros: [i64; 2],
    pub at_ns: u64,
    pub block: u64,
    pub transaction: [u8; 32],
    pub log_index: u64,
}
fn hash(text: &str) -> Result<[u8; 32]> {
    let value = text
        .strip_prefix("0x")
        .filter(|s| s.len() == 64)
        .ok_or(Error::Field("resolution hash"))?;
    let value: [u8; 32] = hex::decode(value)
        .map_err(|_| Error::Field("resolution hash"))?
        .try_into()
        .map_err(|_| Error::Field("resolution hash"))?;
    require(value != [0; 32], "resolution zero hash")?;
    Ok(value)
}
#[derive(Deserialize)]
struct Envelope {
    data: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    condition_id: String,
    status: String,
    payouts: Option<[i64; 2]>,
    resolved_at: Option<String>,
    resolved_block: Option<u64>,
    transaction_hash: String,
    log_index: String,
    market_type: Option<String>,
    resolution_source: Option<String>,
}
/// Original strict contract, retained for deterministic replay of cycle policy 1.
pub fn parse_resolution(body: &[u8], condition: [u8; 32]) -> Result<Option<Resolution>> {
    resolution(body, condition, false)
}
/// Policy 2 contract for metadata already validated by discovery/journal recovery.
/// The public API may omit its type. Only standard CTF Up/Down metadata supplies
/// the missing binary-route evidence; other routes still need an explicit type.
/// Receipt/expiry causality and previous-result conflicts remain owner checks.
pub fn parse_market_resolution(body: &[u8], market: &MarketData) -> Result<Option<Resolution>> {
    let known_binary = market.route == crate::Route::Ctf
        && market.labels.iter().any(|s| s == "Up")
        && market.labels.iter().any(|s| s == "Down")
        && market.instruments.iter().all(|id| *id != [0; 32])
        && market.instruments.first() != market.instruments.get(1);
    resolution(body, market.condition, known_binary)
}

/// The public indexer may identify the block before supplying the event identity.
/// This locator is never usable as a resolution on its own.
pub fn missing_binary_resolution_log(body: &[u8], condition: [u8; 32]) -> Option<u64> {
    let envelope: Envelope = serde_json::from_slice(body).ok()?;
    let [row] = envelope.data.as_slice() else {
        return None;
    };
    (row.status == "resolved"
        && row.market_type.as_deref() == Some("BINARY")
        && row.resolution_source.as_deref() == Some("reported")
        && hash(&row.condition_id).ok() == Some(condition)
        && row.transaction_hash.is_empty()
        && row.log_index.is_empty())
    .then_some(row.resolved_block?)
    .filter(|height| *height > 0)
}

pub fn parse_binary_resolution_with_log(
    body: &[u8],
    market: &MarketData,
    transaction: [u8; 32],
    log_index: u64,
) -> Result<Resolution> {
    require(
        market.route == crate::Route::PositionManager
            && missing_binary_resolution_log(body, market.condition).is_some(),
        "resolution fallback scope",
    )?;
    let mut envelope: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| Error::Field("resolution JSON"))?;
    let row = envelope
        .pointer_mut("/data/0")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or(Error::Field("resolution row"))?;
    row.insert(
        "transaction_hash".into(),
        serde_json::json!(format!("0x{}", hex::encode(transaction))),
    );
    row.insert("log_index".into(), serde_json::json!(log_index.to_string()));
    parse_market_resolution(envelope.to_string().as_bytes(), market)?
        .ok_or(Error::Field("resolution fallback did not resolve"))
}
fn resolution(
    body: &[u8],
    condition: [u8; 32],
    allow_missing_type: bool,
) -> Result<Option<Resolution>> {
    require(
        body.len() <= BODY_LIMIT && condition != [0; 32],
        "resolution input",
    )?;
    let envelope: Envelope =
        serde_json::from_slice(body).map_err(|_| Error::Field("resolution JSON"))?;
    require(envelope.data.len() <= 1, "resolution duplicate rows")?;
    let Some(row) = envelope.data.into_iter().next() else {
        return Ok(None);
    };
    require(hash(&row.condition_id)? == condition, "resolution identity")?;
    if row.status != "resolved" {
        require(
            matches!(
                row.status.as_str(),
                "initialized"
                    | "posed"
                    | "proposed"
                    | "challenged"
                    | "reproposed"
                    | "disputed"
                    | "active"
                    | "arbitration"
            ),
            "resolution state",
        )?;
        return Ok(None);
    }
    require(
        (row.market_type.as_deref() == Some("BINARY")
            || (allow_missing_type && row.market_type.is_none()))
            && row.resolution_source.as_deref() == Some("reported"),
        "resolution route",
    )?;
    let payouts = row.payouts.ok_or(Error::Field("resolution payouts"))?;
    require(
        payouts.iter().all(|p| (0..=1_000_000).contains(p))
            && payouts
                .first()
                .zip(payouts.get(1))
                .is_some_and(|(a, b)| a.checked_add(*b) == Some(1_000_000)),
        "resolution conservation",
    )?;
    let at_ns = parse::date(
        row.resolved_at
            .as_deref()
            .ok_or(Error::Field("resolution time"))?,
    )?;
    let block = row
        .resolved_block
        .filter(|b| *b > 0)
        .ok_or(Error::Field("resolution block"))?;
    require(
        !row.log_index.is_empty()
            && row.log_index.len() <= 20
            && row.log_index.bytes().all(|b| b.is_ascii_digit()),
        "resolution log",
    )?;
    let log_index = row
        .log_index
        .parse()
        .map_err(|_| Error::Field("resolution log"))?;
    Ok(Some(Resolution {
        condition,
        payouts_micros: payouts,
        at_ns,
        block,
        transaction: hash(&row.transaction_hash)?,
        log_index,
    }))
}
