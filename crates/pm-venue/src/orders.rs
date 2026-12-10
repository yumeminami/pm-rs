//! Single-use, journal-authorized authenticated order exchanges. No raw response
//! or authentication material is exposed to the durable caller.
use crate::{http, order_wire, require, ApiCredentials, Error, Result};
use pm_journal::{PreparedReceipt, SendPermit};
use pm_types::{CancelOrder, PlaceOrder};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "order_pair_tests.rs"]
mod pair_tests;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClobBinding {
    pub origin: String,
    pub owner_sha256: [u8; 32],
}
pub(crate) fn endpoint(origin: &str) -> Result<http::Endpoint> {
    let endpoint = http::Endpoint::parse(origin)?;
    require(
        (!endpoint.tls || (endpoint.host == "clob.polymarket.com" && endpoint.port == 443))
            && endpoint.path == "/",
        "authenticated CLOB origin",
    )?;
    Ok(endpoint)
}
pub(crate) fn canonical(e: &http::Endpoint) -> String {
    let host = if e.host.contains(':') {
        format!("[{}]", e.host)
    } else {
        e.host.clone()
    };
    format!(
        "{}://{}:{}",
        if e.tls { "https" } else { "http" },
        host,
        e.port
    )
}
impl ClobBinding {
    pub fn validate(&self) -> Result<()> {
        require(
            self.owner_sha256 != [0; 32] && self.origin == canonical(&endpoint(&self.origin)?),
            "CLOB binding",
        )
    }
    pub fn provider(&self) -> Result<[u8; 32]> {
        Ok(endpoint(&self.origin)?.identity)
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Operation {
    Post,
    Get,
    Delete,
}
impl Operation {
    pub fn method(self) -> &'static str {
        match self {
            Self::Post => "POST",
            Self::Get => "GET",
            Self::Delete => "DELETE",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RequestBinding {
    pub seq: u64,
    pub sha256: [u8; 32],
    pub length: u64,
}
impl RequestBinding {
    pub fn new(seq: u64, body: &[u8]) -> Self {
        Self {
            seq,
            sha256: pm_codec::sha256(body),
            length: u64::try_from(body.len()).unwrap_or(u64::MAX),
        }
    }
    pub fn prepared(seq: u64, receipt: &PreparedReceipt) -> Self {
        Self {
            seq,
            sha256: *receipt.request_sha256(),
            length: receipt.request_len(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExchangeEvidence {
    pub operation: Operation,
    pub order_hash: [u8; 32],
    pub provider: [u8; 32],
    pub owner_sha256: [u8; 32],
    pub timestamp: u64,
    pub request: RequestBinding,
    pub response_sha256: [u8; 32],
    pub response_len: usize,
    pub class: String,
}
impl ExchangeEvidence {
    pub fn validate(
        &self,
        binding: &ClobBinding,
        hash: &[u8; 32],
        request: &RequestBinding,
    ) -> Result<()> {
        require(
            self.order_hash == *hash
                && self.provider == binding.provider()?
                && self.owner_sha256 == binding.owner_sha256
                && self.timestamp > 0
                && self.request == *request
                && self.response_len <= 262_144
                && matches!(
                    self.class.as_str(),
                    "projected" | "empty" | "object" | "array" | "other" | "transport"
                ),
            "authenticated exchange binding",
        )
    }
}
// All fields here are projected/public. No Debug on transport or credentials.
pub struct Exchange {
    pub evidence: ExchangeEvidence,
    pub status: u16,
    pub body: Vec<u8>,
    pub error: Option<&'static str>,
}
pub struct ExpectedSignedOrder {
    pub post_only: bool,
    pub buy_budget: Option<pm_types::BuyBudget>,
    pub order: pm_sign::Order,
    pub domain: pm_sign::Domain,
    pub authorizer: [u8; 20],
    pub wallet_signer: crate::WalletSigner,
}
#[derive(Clone, Copy)]
pub struct PostAuthorization<'a> {
    pub receipt: &'a PreparedReceipt,
    pub expected: &'a ExpectedSignedOrder,
    pub stop: &'a pm_journal::StopFence,
}
pub struct BatchLeg<'a> {
    pub permit: SendPermit<PlaceOrder>,
    pub sequence: u64,
    pub receipt: &'a PreparedReceipt,
    pub expected: &'a ExpectedSignedOrder,
    pub market: crate::MarketOrder,
}
/// One irreversible choice for this request, shared by the HTTP driver and
/// the caller handling a timeout or connection failure.
enum FirstWrite {
    SealedUnsent,
    Attempted(Option<u64>),
}

/// One request's final local authorization, after connection setup and before Hyper accepts it.
#[derive(Clone)]
pub struct PostGate {
    claimed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    first_write: std::sync::Arc<std::sync::OnceLock<FirstWrite>>,
    check: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    revoked: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl PostGate {
    pub fn new(check: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            check: std::sync::Arc::new(check),
            claimed: Default::default(),
            first_write: Default::default(),
            revoked: Default::default(),
        }
    }
    pub fn revoke(&self) {
        self.revoked
            .store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn first_write_ms(&self) -> Option<u64> {
        match self.first_write.get() {
            Some(FirstWrite::Attempted(ms)) => *ms,
            _ => None,
        }
    }
    fn seal_if_unsent(&self) -> bool {
        matches!(
            self.first_write.get_or_init(|| FirstWrite::SealedUnsent),
            FirstWrite::SealedUnsent
        )
    }
    pub(crate) fn allow_write(&self) -> bool {
        if !self.allows() {
            self.seal_if_unsent();
            return false;
        }
        matches!(
            self.first_write.get_or_init(|| {
                FirstWrite::Attempted(crate::wall_time_ns().ok().map(|ns| ns / 1_000_000))
            }),
            FirstWrite::Attempted(_)
        )
    }
    pub(crate) fn allows(&self) -> bool {
        (self.check)() && !self.revoked.load(std::sync::atomic::Ordering::Acquire)
    }
}
pub const LOCAL_POST_WITHHELD: &str = "order withheld before HTTP submission";

#[derive(Clone, Copy, Default)]
struct Dispatch<'a> {
    post: Option<&'a PostGate>,
    clock: Option<&'a crate::TimeLease>,
    stop: Option<&'a pm_journal::StopFence>,
}
pub struct ClobClient {
    endpoint: http::Endpoint,
    credentials: ApiCredentials,
    binding: ClobBinding,
    persistent: Option<http::Persistent>,
}
impl ClobClient {
    pub fn new(origin: &str, credentials: ApiCredentials) -> Result<Self> {
        Ok(Self::from_endpoint(endpoint(origin)?, credentials))
    }
    pub(crate) fn from_endpoint(endpoint: http::Endpoint, credentials: ApiCredentials) -> Self {
        let binding = ClobBinding {
            origin: canonical(&endpoint),
            owner_sha256: pm_codec::sha256(credentials.owner().as_bytes()),
        };
        Self {
            endpoint,
            credentials,
            binding,
            persistent: None,
        }
    }
    pub fn with_persistent_transport(mut self) -> Result<Self> {
        self.persistent = Some(http::Persistent::new(self.endpoint.clone())?);
        Ok(self)
    }
    pub fn binding(&self) -> &ClobBinding {
        &self.binding
    }
    pub fn credentials(&self) -> &ApiCredentials {
        &self.credentials
    }
    pub fn is_loopback(&self) -> bool {
        !self.endpoint.tls
    }
    pub fn require_opening_enabled(&self, timestamp: u64) -> Result<()> {
        let reply = self
            .send_http(
                "GET",
                "/auth/ban-status/closed-only",
                Vec::new(),
                timestamp,
                Dispatch {
                    post: None,
                    clock: None,
                    stop: None,
                },
            )?
            .ok_or(Error::Transport("closed-only check unavailable"))?;
        require(reply.status == 200, "closed-only status unavailable")?;
        let status: serde_json::Value =
            serde_json::from_slice(&reply.body).map_err(|_| Error::Field("closed-only result"))?;
        require(
            status
                .get("closed_only")
                .and_then(serde_json::Value::as_bool)
                == Some(false),
            "CLOB account does not allow opening orders",
        )
    }

    pub fn heartbeat(&self, id: &str, timestamp: u64) -> Result<(bool, String)> {
        let body = serde_json::to_vec(&serde_json::json!({"heartbeat_id":id}))
            .map_err(|_| Error::Field("heartbeat body"))?;
        let reply = self
            .send_http(
                "POST",
                "/v1/heartbeats",
                body,
                timestamp,
                Dispatch {
                    post: None,
                    clock: None,
                    stop: None,
                },
            )?
            .ok_or(Error::Transport("CLOB heartbeat unavailable"))?;
        heartbeat_result(reply.status, &reply.body)
    }
    pub fn post(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        timestamp: u64,
    ) -> Result<Exchange> {
        self.post_inner(permit, seq, auth, timestamp, None, None)
    }
    pub fn post_with_clock(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        clock: &crate::TimeLease,
    ) -> Result<Exchange> {
        require(
            clock.provider() == self.endpoint.identity,
            "clock/order origin mismatch",
        )?;
        self.post_inner(permit, seq, auth, clock.timestamp()?, Some(clock), None)
    }
    pub fn post_with_market(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        clock: &crate::TimeLease,
        policy: crate::MarketOrder,
    ) -> Result<Exchange> {
        self.post_with_market_gate(permit, seq, auth, clock, policy, None)
    }
    pub fn post_with_market_gate(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        clock: &crate::TimeLease,
        policy: crate::MarketOrder,
        gate: Option<&PostGate>,
    ) -> Result<Exchange> {
        require(
            clock.provider() == self.endpoint.identity,
            "clock/order origin mismatch",
        )?;
        if let Some(gate) = gate {
            require(
                !gate.claimed.swap(true, std::sync::atomic::Ordering::AcqRel),
                "reused POST gate",
            )?;
            require(gate.allows(), LOCAL_POST_WITHHELD)?;
        }
        policy.check(auth.receipt, auth.expected, clock.bounds()?)?;
        let clock = clock.for_window(
            policy.metadata.start_ns,
            policy.metadata.end_ns,
            pm_oms::send_lead_ns(policy.intent.order_type()),
        )?;
        self.post_inner(permit, seq, auth, clock.timestamp()?, Some(&clock), gate)
    }
    pub fn post_pair(
        &self,
        legs: [BatchLeg<'_>; 2],
        clock: &crate::TimeLease,
        stop: &pm_journal::StopFence,
    ) -> Result<[Exchange; 2]> {
        Ok(self.post_pair_measured(legs, clock, stop)?.0)
    }

    /// Return time spent in the HTTP exchange, including connection and body read.
    pub fn post_pair_measured(
        &self,
        legs: [BatchLeg<'_>; 2],
        clock: &crate::TimeLease,
        stop: &pm_journal::StopFence,
    ) -> Result<([Exchange; 2], Duration)> {
        let [up, down] = legs;
        let a = up.market;
        let b = down.market;
        require(
            clock.provider() == self.endpoint.identity
                && a.metadata.start_ns == b.metadata.start_ns
                && a.metadata.end_ns == b.metadata.end_ns
                && a.intent.instrument() != b.intent.instrument()
                && a.intent.id() != b.intent.id()
                && [a, b].iter().all(|m| {
                    m.intent.side() == pm_types::Side::Buy
                        && m.intent.order_type() == pm_types::OrderType::Gtc
                })
                && up.expected.post_only
                && down.expected.post_only,
            "CLOB pair window/identity/order type",
        )?;
        stop.check()
            .map_err(|_| Error::Field("persistent stop fence"))?;
        let bounds = clock.bounds()?;
        let body = |leg: BatchLeg<'_>| -> Result<_> {
            leg.market.check(leg.receipt, leg.expected, bounds)?;
            let (request, bytes) =
                self.verified_order(leg.permit, leg.sequence, leg.receipt, leg.expected)?;
            Ok((*leg.receipt.order_hash(), request, bytes))
        };
        let (up_hash, up_request, up_body) = body(up)?;
        let (down_hash, down_request, down_body) = body(down)?;
        require(up_hash != down_hash, "duplicate CLOB pair hash")?;
        let clock = clock.for_window(
            a.metadata.start_ns,
            a.metadata.end_ns,
            pm_oms::send_lead_ns(a.intent.order_type()),
        )?;
        let timestamp = clock.timestamp()?;
        let mut payload = vec![b'['];
        payload.extend(up_body);
        payload.push(b',');
        payload.extend(down_body);
        payload.push(b']');
        let started = Instant::now();
        let reply = self.send_http(
            "POST",
            "/orders",
            payload,
            timestamp,
            Dispatch {
                post: None,
                clock: Some(&clock),
                stop: Some(stop),
            },
        )?;
        let http_elapsed = started.elapsed();
        // Only a uniquely identified result can transition a leg. A rejected row
        // without an ID, a malformed response, or a lost packet requires a GET.
        let rows = reply
            .as_ref()
            .filter(|r| r.status == 200)
            .and_then(|r| serde_json::from_slice::<Vec<&serde_json::value::RawValue>>(&r.body).ok())
            .filter(|rows| rows.len() == 2);
        let project = |hash, request| {
            self.project_exchange(
                Operation::Post,
                hash,
                request,
                timestamp,
                reply.as_ref(),
                |_| {
                    let expected = format!("0x{}", hex::encode(hash));
                    let mut matches = rows.iter().flatten().filter(|row| {
                        order_wire::batch_hash(row.get().as_bytes())
                            .is_ok_and(|id| id.as_deref() == Some(&expected))
                    });
                    let row = matches
                        .next()
                        .filter(|_| matches.next().is_none())
                        .ok_or(Error::Field("CLOB pair result unavailable"))?;
                    order_wire::project(Operation::Post, row.get().as_bytes())
                },
            )
        };
        Ok((
            [
                project(up_hash, up_request),
                project(down_hash, down_request),
            ],
            http_elapsed,
        ))
    }
    fn post_inner(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        timestamp: u64,
        clock: Option<&crate::TimeLease>,
        post: Option<&PostGate>,
    ) -> Result<Exchange> {
        let PostAuthorization {
            receipt,
            expected,
            stop,
        } = auth;
        stop.check()
            .map_err(|_| Error::Field("persistent stop fence"))?;
        let (request, bytes) = self.verified_order(permit, seq, receipt, expected)?;
        self.exchange(
            Operation::Post,
            *receipt.order_hash(),
            request,
            bytes,
            timestamp,
            Dispatch {
                post,
                clock,
                stop: Some(stop),
            },
        )
    }
    fn verified_order(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        receipt: &PreparedReceipt,
        expected: &ExpectedSignedOrder,
    ) -> Result<(RequestBinding, Vec<u8>)> {
        let (actual_seq, digest, _, bytes) = permit.into_request();
        let request = RequestBinding::new(actual_seq, &bytes);
        require(
            actual_seq > 0
                && actual_seq == seq
                && digest.as_bytes() == &request.sha256
                && request == RequestBinding::prepared(seq, receipt),
            "POST permit binding",
        )?;
        order_wire::verify(&bytes, receipt, expected, &self.credentials)?;
        Ok((request, bytes))
    }
    pub fn cancel(
        &self,
        permit: SendPermit<CancelOrder>,
        request: &RequestBinding,
        hash: [u8; 32],
        timestamp: u64,
    ) -> Result<Exchange> {
        let (seq, digest, _, bytes) = permit.into_request();
        require(
            seq > 0
                && RequestBinding::new(seq, &bytes) == *request
                && digest.as_bytes() == &request.sha256
                && bytes == format!("{{\"orderID\":\"0x{}\"}}", hex::encode(hash)).as_bytes(),
            "DELETE permit binding",
        )?;
        self.exchange(
            Operation::Delete,
            hash,
            request.clone(),
            bytes,
            timestamp,
            Dispatch::default(),
        )
    }
    pub fn get(&self, hash: [u8; 32], timestamp: u64) -> Result<Exchange> {
        self.exchange(
            Operation::Get,
            hash,
            RequestBinding::new(0, &[]),
            Vec::new(),
            timestamp,
            Dispatch::default(),
        )
    }

    pub async fn open_orders(
        &self,
        query: &crate::OpenOrdersQuery,
        timestamp: u64,
    ) -> Result<crate::OpenOrdersPage> {
        crate::open_orders::read(&self.endpoint, &self.credentials, query, timestamp).await
    }

    fn exchange(
        &self,
        operation: Operation,
        hash: [u8; 32],
        request_binding: RequestBinding,
        body: Vec<u8>,
        timestamp: u64,
        dispatch: Dispatch<'_>,
    ) -> Result<Exchange> {
        require(hash != [0; 32], "order hash")?;
        let path = if operation == Operation::Get {
            format!("/data/order/0x{}", hex::encode(hash))
        } else {
            "/order".into()
        };
        let reply = self.send_http(operation.method(), &path, body, timestamp, dispatch)?;
        Ok(self.project_exchange(
            operation,
            hash,
            request_binding,
            timestamp,
            reply.as_ref(),
            |reply| {
                if operation == Operation::Delete {
                    order_wire::project_cancel(&reply.body, hash)
                } else {
                    order_wire::project(operation, &reply.body)
                }
            },
        ))
    }
    fn send_http(
        &self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        timestamp: u64,
        dispatch: Dispatch<'_>,
    ) -> Result<Option<http::Reply>> {
        let mut request =
            self.credentials
                .request(&self.endpoint.authority, method, path, timestamp, body)?;
        if let Some(post) = dispatch.post {
            request.extensions_mut().insert(post.clone());
        }
        if let Some(persistent) = self
            .persistent
            .as_ref()
            .filter(|_| path == "/order" || path.starts_with("/data/order/"))
        {
            return Self::http_outcome(
                dispatch.post,
                persistent.request(request, 262_144, dispatch.clock, dispatch.stop),
            );
        }
        let tls = http::tls()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Transport("CLOB runtime"))?;
        let result = runtime.block_on(http::request_guarded(
            &self.endpoint,
            &tls,
            request,
            262_144,
            dispatch.clock,
            dispatch.stop,
        ));
        runtime.shutdown_background();
        Self::http_outcome(dispatch.post, result)
    }
    pub(crate) fn http_outcome(
        post: Option<&PostGate>,
        result: Result<http::Reply>,
    ) -> Result<Option<http::Reply>> {
        match result {
            Ok(reply) => Ok(Some(reply)),
            // Sealing and the driver's first write compete for the same cell.
            // A late driver cannot write after this returns a local withdrawal.
            Err(_) if post.is_some_and(PostGate::seal_if_unsent) => {
                Err(Error::Field(LOCAL_POST_WITHHELD))
            }
            Err(_) => Ok(None),
        }
    }
    fn project_exchange(
        &self,
        operation: Operation,
        hash: [u8; 32],
        request_binding: RequestBinding,
        timestamp: u64,
        result: Option<&http::Reply>,
        project: impl FnOnce(&http::Reply) -> Result<Vec<u8>>,
    ) -> Exchange {
        let mut evidence = ExchangeEvidence {
            operation,
            order_hash: hash,
            provider: self.endpoint.identity,
            owner_sha256: self.binding.owner_sha256,
            timestamp,
            request: request_binding,
            response_sha256: pm_codec::sha256(&[]),
            response_len: 0,
            class: "transport".into(),
        };
        let Some(reply) = result else {
            return Exchange {
                evidence,
                status: 0,
                body: Vec::new(),
                error: Some("authenticated transport failed"),
            };
        };
        evidence.response_sha256 = pm_codec::sha256(&reply.body);
        evidence.response_len = reply.body.len();
        evidence.class = match reply.body.iter().find(|b| !b.is_ascii_whitespace()) {
            None => "empty",
            Some(b'{') => "object",
            Some(b'[') => "array",
            _ => "other",
        }
        .into();
        let projected = (reply.status == 200).then(|| project(reply)).transpose();
        let (body, error) = match projected {
            Ok(Some(body)) => {
                evidence.class = "projected".into();
                (body, None)
            }
            _ => (Vec::new(), Some("authenticated response unavailable")),
        };
        Exchange {
            evidence,
            status: reply.status,
            body,
            error,
        }
    }
}

fn heartbeat_result(status: u16, body: &[u8]) -> Result<(bool, String)> {
    require(matches!(status, 200 | 400), "CLOB heartbeat status")?;
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| Error::Field("CLOB heartbeat result"))?;
    require(
        status == 200
            || value.get("error_msg").and_then(serde_json::Value::as_str)
                == Some("Invalid Heartbeat ID"),
        "CLOB heartbeat rejected",
    )?;
    let id = value
        .get("heartbeat_id")
        .and_then(serde_json::Value::as_str)
        .ok_or(Error::Field("CLOB heartbeat id"))?;
    require(
        id.len() <= 128
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (status == 400 || !id.is_empty()),
        "CLOB heartbeat id",
    )?;
    Ok((status == 200, id.into()))
}

#[cfg(test)]
#[test]
fn heartbeat_accepts_only_confirmed_id_or_explicit_resync() {
    assert_eq!(
        heartbeat_result(200, br#"{"heartbeat_id":"abc-123"}"#).ok(),
        Some((true, "abc-123".into()))
    );
    assert_eq!(
        heartbeat_result(
            400,
            br#"{"error_msg":"Invalid Heartbeat ID","heartbeat_id":""}"#
        )
        .ok(),
        Some((false, String::new()))
    );
    assert!(heartbeat_result(400, br#"{"error":"invalid","heartbeat_id":"abc-123"}"#).is_err());
    assert!(heartbeat_result(200, br#"{"heartbeat_id":""}"#).is_err());
}
