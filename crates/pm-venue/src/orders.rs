//! Single-use, journal-authorized authenticated order exchanges. No raw response
//! or authentication material is exposed to the durable caller.
use crate::{http, order_wire, require, ApiCredentials, Error, Result};
use pm_journal::{PreparedReceipt, SendPermit};
use pm_types::{CancelOrder, PlaceOrder};
use serde::{Deserialize, Serialize};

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
#[derive(Clone, Copy, Default)]
struct Dispatch<'a> {
    clock: Option<&'a crate::TimeLease>,
    stop: Option<&'a pm_journal::StopFence>,
}
pub struct ClobClient {
    endpoint: http::Endpoint,
    credentials: ApiCredentials,
    binding: ClobBinding,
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
        }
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
    pub fn post(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        timestamp: u64,
    ) -> Result<Exchange> {
        self.post_inner(permit, seq, auth, timestamp, None)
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
        self.post_inner(permit, seq, auth, clock.timestamp()?, Some(clock))
    }
    pub fn post_with_market(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        clock: &crate::TimeLease,
        policy: crate::MarketOrder,
    ) -> Result<Exchange> {
        require(
            clock.provider() == self.endpoint.identity,
            "clock/order origin mismatch",
        )?;
        policy.check(auth.receipt, auth.expected, clock.bounds()?)?;
        let clock = clock.for_window(
            policy.metadata.start_ns,
            policy.metadata.end_ns,
            pm_oms::send_lead_ns(policy.intent.order_type()),
        )?;
        self.post_inner(permit, seq, auth, clock.timestamp()?, Some(&clock))
    }
    fn post_inner(
        &self,
        permit: SendPermit<PlaceOrder>,
        seq: u64,
        auth: PostAuthorization<'_>,
        timestamp: u64,
        clock: Option<&crate::TimeLease>,
    ) -> Result<Exchange> {
        let PostAuthorization {
            receipt,
            expected,
            stop,
        } = auth;
        stop.check()
            .map_err(|_| Error::Field("persistent stop fence"))?;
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
        self.exchange(
            Operation::Post,
            *receipt.order_hash(),
            request,
            bytes,
            timestamp,
            Dispatch {
                clock,
                stop: Some(stop),
            },
        )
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
        let request = self.credentials.request(
            &self.endpoint.authority,
            operation.method(),
            &path,
            timestamp,
            body,
        )?;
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
        let Ok(reply) = result else {
            return Ok(Exchange {
                evidence,
                status: 0,
                body: Vec::new(),
                error: Some("authenticated transport failed"),
            });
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
        let projected = (reply.status == 200)
            .then(|| order_wire::project(operation, &reply.body))
            .transpose();
        let (body, error) = match projected {
            Ok(Some(body)) => {
                evidence.class = "projected".into();
                (body, None)
            }
            _ => (Vec::new(), Some("authenticated response unavailable")),
        };
        Ok(Exchange {
            evidence,
            status: reply.status,
            body,
            error,
        })
    }
}
