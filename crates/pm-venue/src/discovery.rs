//! Authenticated, read-only discovery of transactions for a known order.
//! Only selected typed fields survive the boundary; secrets and unknown reply
//! fields never enter the journal. See ENGINE_SLICE, Authenticated trade discovery.
//! R12: the batch fetch keeps request validation, one read and sanitized result
//! projection together; all failures share one redacted response fingerprint.
use crate::{http, require, trades::ascii_id, Error, ExpectedOrder, Result};
use base64::{engine::general_purpose::URL_SAFE, Engine};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use pm_ledger::Settlement;
use serde::{Deserialize, Serialize};

/// Intentionally neither Debug nor Serialize. Construct from a bounded secret
/// file supplied by the operator, never from an argument containing a secret.
pub struct ApiCredentials {
    key: String,
    secret: Vec<u8>,
    passphrase: String,
    address: [u8; 20],
}
impl ApiCredentials {
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            api_key: String,
            api_secret: String,
            passphrase: String,
            address: String,
        }
        require(bytes.len() <= 4096, "credential file bound")?;
        // serde errors can contain an unknown field supplied in the secret file.
        let input: Input =
            serde_json::from_slice(bytes).map_err(|_| Error::Field("credential JSON"))?;
        require(ascii_id(&input.api_key), "API key")?;
        require(
            !input.passphrase.is_empty()
                && input.passphrase.len() <= 256
                && input.passphrase.bytes().all(|b| b.is_ascii_graphic()),
            "API passphrase",
        )?;
        let secret = URL_SAFE
            .decode(input.api_secret)
            .map_err(|_| Error::Field("API secret encoding"))?;
        require((16..=128).contains(&secret.len()), "API secret length")?;
        let address = crate::receipts::bytes::<20>(&input.address)?;
        require(address != [0; 20], "API signer address")?;
        Ok(Self {
            key: input.api_key,
            secret,
            passphrase: input.passphrase,
            address,
        })
    }
    pub fn owner(&self) -> &str {
        &self.key
    }
    /// Contains private credentials. Only send to the authenticated user WebSocket.
    pub fn user_stream_subscription(&self) -> String {
        serde_json::json!({
            "type": "user", "markets": [],
            "auth": {
                "apiKey": self.key,
                "secret": URL_SAFE.encode(&self.secret),
                "passphrase": self.passphrase
            }
        })
        .to_string()
    }
    pub fn address(&self) -> [u8; 20] {
        self.address
    }
    pub(crate) fn request(
        &self,
        authority: &str,
        method: &str,
        path: &str,
        timestamp: u64,
        body: Vec<u8>,
    ) -> Result<Request<Full<Bytes>>> {
        require(timestamp > 0, "authentication timestamp")?;
        let timestamp = timestamp.to_string();
        let signed_path = path.split_once('?').map_or(path, |(path, _)| path);
        let signature = pm_sign::hmac(
            &self.secret,
            &[
                timestamp.as_bytes(),
                method.as_bytes(),
                signed_path.as_bytes(),
                &body,
            ],
        )
        .map_err(|_| Error::Field("HMAC"))?;
        Request::builder()
            .method(method)
            .uri(path)
            .header("Host", authority)
            .header("Connection", "close")
            .header("Content-Type", "application/json")
            .header("POLY_ADDRESS", format!("0x{}", hex::encode(self.address)))
            .header("POLY_API_KEY", &self.key)
            .header("POLY_PASSPHRASE", &self.passphrase)
            .header("POLY_TIMESTAMP", timestamp)
            .header("POLY_SIGNATURE", URL_SAFE.encode(signature))
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| Error::Field("authentication header"))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TradeStage {
    Pending,
    Confirmed,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredTrade {
    pub trade_id: String,
    pub transaction: Option<[u8; 32]>,
    pub quantity_micros: i64,
    pub price_pips: u32,
    pub match_time: u64,
    pub stage: TradeStage,
}
impl DiscoveredTrade {
    pub fn validate(&self) -> Result<()> {
        require(ascii_id(&self.trade_id), "trade id")?;
        require(
            self.quantity_micros > 0 && self.price_pips > 0 && self.price_pips < 10_000,
            "discovered amounts",
        )?;
        require(self.transaction != Some([0; 32]), "discovered transaction")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryPage {
    pub provider: [u8; 32],
    pub owner_sha256: [u8; 32],
    pub order_hash: [u8; 32],
    pub wallet: [u8; 20],
    pub instrument: [u8; 32],
    pub buy: bool,
    pub timestamp: u64,
    pub cursor: String,
    pub next_cursor: Option<String>,
    pub response_sha256: [u8; 32],
    pub response_len: usize,
    pub trades: Vec<DiscoveredTrade>,
}
pub(crate) fn cursor_valid(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
}
impl DiscoveryPage {
    pub fn validate(&self) -> Result<()> {
        require(
            self.provider != [0; 32]
                && self.owner_sha256 != [0; 32]
                && self.order_hash != [0; 32]
                && self.wallet != [0; 20]
                && self.instrument != [0; 32]
                && self.timestamp > 0,
            "discovery identity",
        )?;
        require(
            cursor_valid(&self.cursor)
                && self.cursor != "LTE="
                && self
                    .next_cursor
                    .as_deref()
                    .is_none_or(|c| cursor_valid(c) && c != "LTE=" && c != self.cursor),
            "discovery cursor",
        )?;
        require(
            self.response_len <= 1_048_576 && self.trades.len() <= 1000,
            "discovery bounds",
        )?;
        let mut ids = std::collections::BTreeSet::new();
        for trade in &self.trades {
            trade.validate()?;
            require(ids.insert(&trade.trade_id), "duplicate discovered trade")?;
        }
        Ok(())
    }
}
pub(crate) fn encoded_cursor(text: &str) -> String {
    // Cursor syntax is already constrained. Only the three base64 punctuation
    // bytes need URL escaping; '+' must not become a form-encoded space.
    text.replace('+', "%2B")
        .replace('/', "%2F")
        .replace('=', "%3D")
}

pub fn fetch_trade_page(
    origin: &str,
    credentials: &ApiCredentials,
    expected: &ExpectedOrder<'_>,
    cursor: &str,
    timestamp: u64,
) -> Result<DiscoveryPage> {
    fetch_trade_pages(
        origin,
        credentials,
        std::slice::from_ref(expected),
        cursor,
        timestamp,
    )?
    .pop()
    .ok_or(Error::Field("missing discovery projection"))
}

/// Maximum number of order projections sharing one bounded HTTP response.
pub const TRADE_PAGE_BATCH_LIMIT: usize = 512;

/// Fetch one wallet/asset/cursor page and independently project every order.
/// Results have input order; a malformed projection rejects the whole batch.
pub fn fetch_trade_pages(
    origin: &str,
    credentials: &ApiCredentials,
    orders: &[ExpectedOrder<'_>],
    cursor: &str,
    timestamp: u64,
) -> Result<Vec<DiscoveryPage>> {
    require(
        !orders.is_empty() && orders.len() <= TRADE_PAGE_BATCH_LIMIT,
        "discovery batch bound",
    )?;
    let expected = orders
        .first()
        .ok_or(Error::Field("empty discovery batch"))?;
    let mut hashes = std::collections::BTreeSet::new();
    for order in orders {
        require(
            order.owner == credentials.owner()
                && order.wallet != [0; 20]
                && order.wallet == expected.wallet
                && order.instrument == expected.instrument
                && order.hash != [0; 32]
                && hashes.insert(order.hash),
            "discovery batch scope",
        )?;
    }
    let (endpoint, reply) = read_scope(
        origin,
        credentials,
        expected.wallet,
        TradeScope::Asset(expected.instrument),
        cursor,
        timestamp,
    )?;
    let fault = || reply_fault(&reply);
    let pages = crate::trades::parse_trade_batch(&reply.body, orders).map_err(|_| fault())?;
    let response_sha256 = pm_codec::sha256(&reply.body);
    let owner_sha256 = pm_codec::sha256(credentials.key.as_bytes());
    orders
        .iter()
        .zip(pages)
        .map(|(expected, page)| {
            let result = DiscoveryPage {
                provider: endpoint.identity,
                owner_sha256,
                order_hash: expected.hash,
                wallet: expected.wallet,
                instrument: expected.instrument.bytes(),
                buy: expected.side == pm_types::Side::Buy,
                timestamp,
                cursor: cursor.into(),
                next_cursor: page.next_cursor,
                response_sha256,
                response_len: reply.body.len(),
                trades: page
                    .fills
                    .into_iter()
                    .map(|f| DiscoveredTrade {
                        trade_id: f.trade_id,
                        transaction: f.transaction,
                        quantity_micros: f.quantity.micros(),
                        price_pips: f.price.pips(),
                        match_time: f.match_time.seconds(),
                        stage: match f.settlement {
                            Settlement::Provisional => TradeStage::Pending,
                            Settlement::Final => TradeStage::Confirmed,
                            Settlement::Reversed => TradeStage::Failed,
                        },
                    })
                    .collect(),
            };
            result.validate().map_err(|_| fault())?;
            Ok(result)
        })
        .collect()
}

pub(crate) fn reply_fault(reply: &http::Reply) -> Error {
    Error::AuthenticatedReply {
        status: reply.status,
        length: reply.body.len(),
        sha256: pm_codec::sha256(&reply.body),
        class: match reply.body.iter().find(|b| !b.is_ascii_whitespace()) {
            None => "empty",
            Some(b'{') => "object",
            Some(b'[') => "array",
            _ => "other",
        },
    }
}

pub(crate) enum TradeScope {
    Asset(pm_types::InstrumentId),
    Market([u8; 32]),
}

pub(crate) fn read_scope(
    origin: &str,
    credentials: &ApiCredentials,
    wallet: [u8; 20],
    scope: TradeScope,
    cursor: &str,
    timestamp: u64,
) -> Result<(http::Endpoint, http::Reply)> {
    require(wallet != [0; 20], "discovery wallet")?;
    let endpoint = http::Endpoint::parse(origin)?;
    require(
        (!endpoint.tls || (endpoint.host == "clob.polymarket.com" && endpoint.port == 443))
            && endpoint.path == "/",
        "authenticated CLOB origin",
    )?;
    require(
        cursor_valid(cursor) && cursor != "LTE=" && timestamp > 0,
        "discovery request",
    )?;
    let timestamp_text = timestamp.to_string();
    // The official client signs /data/trades, excluding its query string.
    let signature = pm_sign::hmac(
        &credentials.secret,
        &[timestamp_text.as_bytes(), b"GET", b"/data/trades"],
    )
    .map_err(|_| Error::Field("HMAC"))?;
    let filter = match scope {
        TradeScope::Asset(instrument) => {
            let mut token = [0; 78];
            let token = instrument
                .write_decimal(&mut token)
                .map_err(|_| Error::Field("discovery instrument"))?;
            format!("asset_id={token}")
        }
        TradeScope::Market(condition) => {
            require(condition != [0; 32], "discovery market")?;
            format!("market=0x{}", hex::encode(condition))
        }
    };
    let path = format!(
        "/data/trades?maker_address=0x{}&{}&next_cursor={}",
        hex::encode(wallet),
        filter,
        encoded_cursor(cursor)
    );
    let request = Request::builder()
        .method("GET")
        .uri(path)
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .header(
            "POLY_ADDRESS",
            format!("0x{}", hex::encode(credentials.address)),
        )
        .header("POLY_API_KEY", &credentials.key)
        .header("POLY_PASSPHRASE", &credentials.passphrase)
        .header("POLY_TIMESTAMP", timestamp_text)
        .header("POLY_SIGNATURE", URL_SAFE.encode(signature))
        .body(Full::new(Bytes::new()))
        .map_err(|_| Error::Field("authentication header"))?;
    let tls = http::tls()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("CLOB runtime"))?;
    let result = runtime.block_on(http::request(&endpoint, &tls, request, 1_048_576));
    runtime.shutdown_background();
    let reply = result?;
    if reply.status != 200 {
        return Err(reply_fault(&reply));
    }
    Ok((endpoint, reply))
}
