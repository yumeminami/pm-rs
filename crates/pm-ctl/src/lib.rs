//! Bounded local control protocol. No placement signing or automatic retries.
#![forbid(unsafe_code)]
use serde::{Deserialize, Serialize};
use std::{io, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

pub const REQUEST_LIMIT: usize = 16_384;
pub const PAIRED_DOCUMENT_LIMIT: usize = 8192;
pub const RESPONSE_LIMIT: usize = 1_048_576;
pub const CLIENT_LIMIT: usize = 16;
pub const QUEUE_LIMIT: usize = 16;
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(2);
pub const QUEUE_TIMEOUT: Duration = Duration::from_secs(10);
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u8,
    pub session: u64,
    pub request_id: String,
    pub action: Action,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Action {
    Info,
    AutoParameters,
    AutoConfigure {
        expected: String,
        document: String,
    },
    RedeemRequests,
    RedeemResult {
        redemption: String,
        transaction: String,
        approval: String,
    },
    PairedParameters,
    PairedConfigure {
        expected: String,
        document: String,
    },
    Pause {
        reason: String,
    },
    Resume {
        approval: String,
    },
    ResumeBalances {
        approval: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instrument: Option<String>,
    },
    PaperResolve {
        payout_pips: u32,
        reference: String,
    },
    Place {
        input: serde_json::Value,
    },
    Cancel {
        id: u64,
    },
    CancelAll,
    Shutdown {
        reason: String,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u8,
    pub request_id: String,
    pub ok: bool,
    pub code: String,
    pub data: serde_json::Value,
}
impl Response {
    pub fn error(id: &str, code: &str) -> Self {
        Self {
            version: 1,
            request_id: id.into(),
            ok: false,
            code: code.into(),
            data: serde_json::Value::Null,
        }
    }
    pub fn success(id: &str, data: serde_json::Value) -> Self {
        Self {
            version: 1,
            request_id: id.into(),
            ok: true,
            code: "ok".into(),
            data,
        }
    }
}
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
}
pub fn valid_reason(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
}
pub fn valid_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[test]
fn paired_control_bounds_preserve_raw_documents_and_require_mutation_session() {
    let query = Request {
        version: 1,
        session: 0,
        request_id: "query".into(),
        action: Action::PairedParameters,
    };
    assert!(query.validate());
    let configure = |session, expected: String, document: String| Request {
        version: 1,
        session,
        request_id: "configure".into(),
        action: Action::PairedConfigure { expected, document },
    };
    // The protocol does not normalize nested JSON; its owner must reject duplicates.
    let raw = "{\"version\":1,\"version\":1}";
    let r = configure(1, "ab".repeat(32), raw.into());
    assert!(r.validate());
    let roundtrip =
        serde_json::to_vec(&r).and_then(|bytes| serde_json::from_slice::<Request>(&bytes));
    assert!(roundtrip.is_ok_and(|copy| copy == r));
    assert!(!configure(0, "ab".repeat(32), raw.into()).validate());
    for expected in [
        "a".repeat(63),
        "a".repeat(65),
        "AB".repeat(32),
        "g".repeat(64),
    ] {
        assert!(!configure(1, expected, raw.into()).validate());
    }
    assert!(!configure(1, "ab".repeat(32), String::new()).validate());
    assert!(!configure(
        1,
        "ab".repeat(32),
        "x".repeat(PAIRED_DOCUMENT_LIMIT.saturating_add(1))
    )
    .validate());
}
impl Request {
    pub fn validate(&self) -> bool {
        self.version == 1
            && valid_id(&self.request_id)
            && match &self.action {
                Action::Info
                | Action::PairedParameters
                | Action::AutoParameters
                | Action::RedeemRequests => true,
                Action::RedeemResult {
                    redemption,
                    transaction,
                    approval,
                } => {
                    self.session > 0
                        && valid_sha256(redemption)
                        && valid_id(approval)
                        && transaction
                            .strip_prefix("0x")
                            .is_some_and(|s| valid_sha256(s) && s.bytes().any(|b| b != b'0'))
                }
                Action::PairedConfigure { expected, document }
                | Action::AutoConfigure { expected, document } => {
                    self.session > 0
                        && valid_sha256(expected)
                        && !document.is_empty()
                        && document.len() <= PAIRED_DOCUMENT_LIMIT
                }
                Action::Pause { reason } | Action::Shutdown { reason } => {
                    self.session > 0 && valid_reason(reason)
                }
                Action::Resume { approval } => self.session > 0 && valid_id(approval),
                Action::ResumeBalances {
                    approval,
                    instrument,
                } => {
                    self.session > 0
                        && valid_id(approval)
                        && instrument.as_ref().is_none_or(|s| {
                            !s.is_empty() && s.len() <= 78 && s.bytes().all(|b| b.is_ascii_digit())
                        })
                }
                Action::PaperResolve {
                    payout_pips,
                    reference,
                } => self.session > 0 && [0, 10000].contains(payout_pips) && valid_id(reference),
                Action::Cancel { id } => self.session > 0 && *id > 0,
                Action::Place { .. } | Action::CancelAll => self.session > 0,
            }
    }
}
#[test]
fn redemption_result_requires_session_canonical_identity_and_approval() {
    let mut request = Request {
        version: 1,
        session: 0,
        request_id: "redemption".into(),
        action: Action::RedeemRequests,
    };
    assert!(request.validate());
    let result = |redemption: String, transaction: String, approval: &str| Action::RedeemResult {
        redemption,
        transaction,
        approval: approval.into(),
    };
    request.action = result("ab".repeat(32), format!("0x{}", "cd".repeat(32)), "OPS-17");
    assert!(!request.validate());
    request.session = 1;
    assert!(request.validate());
    for (key, tx, approval) in [
        ("ab".repeat(31), format!("0x{}", "cd".repeat(32)), "OPS-17"),
        ("ab".repeat(32), format!("0x{}", "CD".repeat(32)), "OPS-17"),
        ("ab".repeat(32), format!("0x{}", "00".repeat(32)), "OPS-17"),
        ("ab".repeat(32), format!("0x{}", "cd".repeat(32)), " "),
    ] {
        request.action = result(key, tx, approval);
        assert!(!request.validate());
    }
}
fn invalid(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// Big-endian u32 length followed by exactly one JSON object per connection.
pub async fn read_frame(stream: &mut UnixStream, limit: usize) -> io::Result<Vec<u8>> {
    let length =
        usize::try_from(stream.read_u32().await?).map_err(|_| invalid("control length"))?;
    if length == 0 || length > limit {
        return Err(invalid("control frame bound"));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}
pub async fn write_frame(stream: &mut UnixStream, bytes: &[u8], limit: usize) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > limit {
        return Err(invalid("control frame bound"));
    }
    let length = u32::try_from(bytes.len()).map_err(|_| invalid("control length"))?;
    stream.write_u32(length).await?;
    stream.write_all(bytes).await?;
    stream.flush().await
}
/// Invoke inside an I/O-enabled runtime. Kernel credentials, no env/shell lookup.
pub fn own_uid() -> io::Result<u32> {
    let (a, _b) = UnixStream::pair()?;
    Ok(a.peer_cred()?.uid())
}
pub fn call(path: &Path, request: &Request) -> io::Result<Response> {
    if !request.validate() {
        return Err(invalid("invalid control request"));
    }
    let bytes = serde_json::to_vec(request).map_err(|_| invalid("control JSON"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(CLIENT_TIMEOUT, async {
            let mut socket = UnixStream::connect(path).await?;
            if socket.peer_cred()?.uid() != own_uid()? {
                return Err(invalid("control peer uid"));
            }
            write_frame(&mut socket, &bytes, REQUEST_LIMIT).await?;
            let bytes = read_frame(&mut socket, RESPONSE_LIMIT).await?;
            let response: Response =
                serde_json::from_slice(&bytes).map_err(|_| invalid("control response JSON"))?;
            if response.version != 1 || response.request_id != request.request_id {
                return Err(invalid("control response binding"));
            }
            Ok(response)
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "control timeout; outcome may be unknown; do not retry automatically",
            )
        })?
    })
}
