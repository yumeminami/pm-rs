//! Read-only receipt acquisition with fixed methods and bounded TLS transport.
use crate::{
    http::{self, Endpoint},
    receipts::{bytes, quantity, response, Receipt, BLOCK_LIMIT, RECEIPT_LIMIT},
    require, Error, ReceiptEvidence, ReceiptReading, Result,
};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use std::time::Duration;
use tokio_rustls::TlsConnector;

enum Call {
    Chain,
    Receipt([u8; 32]),
    Finalized,
    Canonical(u64),
    AutoRedemptionLogs {
        wallet: [u8; 20],
        token: [u8; 32],
        first: u64,
        last: u64,
    },
    BinaryResolutionLogs {
        block: u64,
        condition: [u8; 32],
    },
}
impl Call {
    fn request(self) -> Result<(Vec<u8>, usize)> {
        let (id, method, params, bound) = match self {
            Self::Chain => (1, "eth_chainId", serde_json::json!([]), 4096),
            Self::Receipt(tx) => (
                2,
                "eth_getTransactionReceipt",
                serde_json::json!([format!("0x{}", hex::encode(tx))]),
                RECEIPT_LIMIT,
            ),
            Self::Finalized => (
                3,
                "eth_getBlockByNumber",
                serde_json::json!(["finalized", false]),
                BLOCK_LIMIT,
            ),
            Self::Canonical(height) => (
                4,
                "eth_getBlockByNumber",
                serde_json::json!([format!("0x{height:x}"), false]),
                BLOCK_LIMIT,
            ),
            Self::AutoRedemptionLogs {
                wallet,
                token,
                first,
                last,
            } => (
                6,
                "eth_getLogs",
                serde_json::json!([{
                    "address":crate::redemptions::AUTO_REDEEMER,
                    "fromBlock":format!("0x{first:x}"), "toBlock":format!("0x{last:x}"),
                    "topics":[crate::redemptions::AUTO_REDEMPTION,format!("0x{:0>64}",hex::encode(wallet)),format!("0x{}",hex::encode(token))]
                }]),
                16_384,
            ),
            Self::BinaryResolutionLogs { block, condition } => (
                5,
                "eth_getLogs",
                serde_json::json!([{
                    "address":crate::receipts::BINARY_MODULE,
                    "fromBlock":format!("0x{block:x}"), "toBlock":format!("0x{block:x}"),
                    "topics":[crate::receipts::CONDITION_RESOLVED,format!("0x{}",hex::encode(condition))]
                }]),
                16_384,
            ),
        };
        Ok((
            serde_json::to_vec(
                &serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .map_err(Error::Json)?,
            bound,
        ))
    }
}
async fn call(endpoint: &Endpoint, tls: &TlsConnector, call: Call) -> Result<String> {
    let (body, bound) = call.request()?;
    let request = Request::builder()
        .method("POST")
        .uri(&endpoint.path)
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| Error::Transport("HTTP request"))?;
    let reply = http::request(endpoint, tls, request, bound).await?;
    require(reply.status == 200, "RPC HTTP status")?;
    String::from_utf8(reply.body).map_err(|_| Error::Field("RPC UTF-8"))
}
async fn read(endpoint: &Endpoint, tls: &TlsConnector, tx: [u8; 32]) -> Result<ReceiptReading> {
    let chain = call(endpoint, tls, Call::Chain).await?;
    require(
        quantity(&response::<String>(&chain, 1, 4096)?)? == 137,
        "chain id",
    )?;
    let receipt = call(endpoint, tls, Call::Receipt(tx)).await?;
    let parsed: Receipt = response(&receipt, 2, RECEIPT_LIMIT)?;
    require(
        bytes::<32>(&parsed.transaction_hash)? == tx,
        "receipt transaction",
    )?;
    let height = quantity(&parsed.block_number)?;
    // Finality is observed BEFORE canonical membership; an earlier canonical
    // reading followed by a reorg must not be blessed by a newer finalized head.
    let finalized = call(endpoint, tls, Call::Finalized).await?;
    let canonical = call(endpoint, tls, Call::Canonical(height)).await?;
    Ok(ReceiptReading {
        provider: endpoint.identity,
        chain,
        receipt,
        finalized,
        canonical,
    })
}

/// Acquisition retains raw responses; verify_receipt must succeed before the
/// engine can produce a money fact. No caller-supplied RPC method is accepted.
pub fn fetch_receipt(providers: &[String; 2], tx: [u8; 32]) -> Result<ReceiptEvidence> {
    require(tx != [0; 32], "zero transaction")?;
    let [a, b] = providers;
    let (a, b) = (Endpoint::parse(a)?, Endpoint::parse(b)?);
    require(
        a.tls == b.tls && a.identity != b.identity && ((!a.tls && !b.tls) || a.host != b.host),
        "distinct RPC origins",
    )?;
    let tls = http::tls()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("RPC runtime"))?;
    let outcome = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(8), async {
            let first = read(&a, &tls, tx).await?;
            let second = read(&b, &tls, tx).await?;
            Ok(ReceiptEvidence {
                transaction: tx,
                readings: [first, second],
            })
        })
        .await
    });
    // Tokio DNS may use blocking resolver work. The caller's deadline must not
    // wait for a canceled resolver while dropping this short-lived runtime.
    runtime.shutdown_background();
    outcome.map_err(|_| Error::Transport("RPC receipt round deadline"))?
}

pub fn fetch_binary_resolution(
    providers: &[String; 2],
    block: u64,
    condition: [u8; 32],
) -> Result<ReceiptEvidence> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LogIdentity {
        transaction_hash: String,
    }
    require(block > 0 && condition != [0; 32], "resolution locator")?;
    let endpoint = Endpoint::parse(&providers[0])?;
    let tls = http::tls()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("resolution RPC runtime"))?;
    let result = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(2),
            call(
                &endpoint,
                &tls,
                Call::BinaryResolutionLogs { block, condition },
            ),
        )
        .await
    });
    runtime.shutdown_background();
    let raw = result.map_err(|_| Error::Transport("resolution locator deadline"))??;
    let logs: Vec<LogIdentity> = response(&raw, 5, 16_384)?;
    let [log] = logs.as_slice() else {
        return Err(Error::Field("resolution locator log count"));
    };
    fetch_receipt(providers, bytes(&log.transaction_hash)?)
}

/// A bounded log scan supplies a transaction locator only. The account verifies
/// a fresh, finalized receipt from both bound providers before recording money.
pub fn discover_auto_redemption(
    providers: &[String; 2],
    wallet: [u8; 20],
    token: [u8; 32],
    first: u64,
) -> Result<(u64, Option<ReceiptEvidence>)> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Located {
        transaction_hash: String,
    }
    let endpoint = Endpoint::parse(&providers[0])?;
    let tls = http::tls()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("redemption scan runtime"))?;
    let result = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(4), async {
            let raw = call(&endpoint, &tls, Call::Finalized).await?;
            let head = quantity(&response::<crate::receipts::Block>(&raw, 3, BLOCK_LIMIT)?.number)?;
            if head < first {
                return Ok::<_, Error>((first, None));
            }
            let last = first.saturating_add(499).min(head);
            let raw = call(
                &endpoint,
                &tls,
                Call::AutoRedemptionLogs {
                    wallet,
                    token,
                    first,
                    last,
                },
            )
            .await?;
            let logs: Vec<Located> = response(&raw, 6, 16_384)?;
            let tx = logs
                .first()
                .map(|l| bytes::<32>(&l.transaction_hash))
                .transpose()?;
            Ok((last.saturating_add(1), tx))
        })
        .await
    });
    rt.shutdown_background();
    let (next, tx) = result.map_err(|_| Error::Transport("redemption scan deadline"))??;
    Ok((next, tx.map(|tx| fetch_receipt(providers, tx)).transpose()?))
}
