//! Fixed read-only balanceOf acquisition. Both witnesses must agree at the
//! same finalized block hash. Original unknown fields/errors never enter records.
use crate::{
    http::{self, Endpoint},
    receipts::{bytes, integer, quantity, response, BLOCK_LIMIT},
    require, Error, PositionLedger, Result,
};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, time::Duration};
use tokio_rustls::TlsConnector;

pub const PUSD_TOKEN: &str = "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb";
pub const CTF_TOKEN: &str = "0x4d97dcd97ec945f40cf65f87097ace5ea0476045";
const VALUE_LIMIT: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BalanceBinding {
    pub version: u8,
    #[serde(default, skip_serializing_if = "PositionLedger::is_ctf")]
    pub positions: PositionLedger,
    pub config_sha256: [u8; 32],
    pub providers: [[u8; 32]; 2],
}
impl BalanceBinding {
    pub fn validate(&self) -> Result<()> {
        let [a, b] = self.providers;
        require(
            self.version == self.positions.balance_version()
                && self.config_sha256 != [0; 32]
                && a != [0; 32]
                && b != [0; 32]
                && a != b,
            "balance provider binding",
        )
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BalanceBlock {
    pub height: u64,
    pub hash: [u8; 32],
    pub timestamp: u64,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BalanceSample {
    pub block: BalanceBlock,
    pub cash_micros: i64,
    pub share_micros: i64,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum BalanceRpcFault {
    Unavailable,
    Deadline,
    Http,
    Encoding,
    WrongChain,
    Disagree,
    Bound,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "value", deny_unknown_fields)]
enum Selected {
    Chain { chain_id: u64 },
    Block { block: BalanceBlock },
    Amount { micros: i64 },
    Fault { fault: BalanceRpcFault },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ResponseProof {
    sha256: [u8; 32],
    length: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Observation {
    provider: [u8; 32],
    id: u64,
    proof: Option<ResponseProof>,
    selected: Selected,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BalanceEvidence {
    #[serde(default, skip_serializing_if = "PositionLedger::is_ctf")]
    positions: PositionLedger,
    maker: [u8; 20],
    token: [u8; 32],
    observations: Vec<Observation>,
    interrupted: Option<BalanceRpcFault>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BalanceOutcome {
    Reading(BalanceSample),
    Fault(BalanceRpcFault),
}

type Checked<T> = std::result::Result<T, BalanceRpcFault>;
impl BalanceEvidence {
    fn value(&self, provider: [u8; 32], id: u64) -> Checked<&Selected> {
        match self
            .observations
            .iter()
            .find(|o| o.provider == provider && o.id == id)
        {
            Some(Observation {
                selected: Selected::Fault { fault },
                ..
            }) => Err(*fault),
            Some(o) => Ok(&o.selected),
            None => Err(BalanceRpcFault::Unavailable),
        }
    }
    fn block(&self, provider: [u8; 32], id: u64) -> Checked<BalanceBlock> {
        match self.value(provider, id)? {
            Selected::Block { block } => Ok(*block),
            _ => Err(BalanceRpcFault::Encoding),
        }
    }
    fn heads(&self, providers: [[u8; 32]; 2]) -> Checked<[BalanceBlock; 2]> {
        let [a, b] = providers;
        for provider in providers {
            match self.value(provider, 1)? {
                Selected::Chain { chain_id: 137 } => {}
                _ => return Err(BalanceRpcFault::WrongChain),
            }
        }
        let heads = [self.block(a, 2)?, self.block(b, 2)?];
        if heads.iter().any(|head| head.hash == [0; 32]) {
            return Err(BalanceRpcFault::Encoding);
        }
        Ok(heads)
    }
    fn canonical(&self, providers: [[u8; 32]; 2]) -> Checked<BalanceBlock> {
        let heads = self.heads(providers)?;
        let [head_a, head_b] = heads;
        let height = head_a.height.min(head_b.height);
        let [a, b] = providers;
        let (a, b) = (self.block(a, 3)?, self.block(b, 3)?);
        if a != b || a.height != height || a.hash == [0; 32] {
            return Err(BalanceRpcFault::Disagree);
        }
        for head in heads {
            if head.timestamp < a.timestamp || (head.height == height && head != a) {
                return Err(BalanceRpcFault::Disagree);
            }
        }
        Ok(a)
    }
    fn sample(&self, providers: [[u8; 32]; 2]) -> Checked<BalanceSample> {
        if let Some(fault) = self.interrupted {
            return Err(fault);
        }
        let block = self.canonical(providers)?;
        let amount = |provider, id| match self.value(provider, id)? {
            Selected::Amount { micros } if *micros >= 0 => Ok(*micros),
            _ => Err(BalanceRpcFault::Encoding),
        };
        let [a, b] = providers;
        let cash = (amount(a, 4)?, amount(b, 4)?);
        let shares = (amount(a, 5)?, amount(b, 5)?);
        if cash.0 != cash.1 || shares.0 != shares.1 {
            return Err(BalanceRpcFault::Disagree);
        }
        Ok(BalanceSample {
            block,
            cash_micros: cash.0,
            share_micros: shares.0,
        })
    }
}

/// Validate structure separately from peer faults: malformed journal evidence
/// is an error, while an authenticated failed attempt is a replayable fact.
pub fn verify_balances(
    evidence: &BalanceEvidence,
    binding: &BalanceBinding,
    maker: [u8; 20],
    token: InstrumentId,
) -> Result<BalanceOutcome> {
    binding.validate()?;
    require(
        maker != [0; 20]
            && evidence.maker == maker
            && evidence.token == token.bytes()
            && evidence.positions == binding.positions,
        "balance account binding",
    )?;
    require(
        evidence.observations.len() <= 10,
        "balance observation count",
    )?;
    require(
        matches!(
            evidence.interrupted,
            None | Some(BalanceRpcFault::Unavailable | BalanceRpcFault::Deadline)
        ),
        "balance interrupted class",
    )?;
    let mut seen = BTreeSet::new();
    for o in &evidence.observations {
        require(
            binding.providers.contains(&o.provider)
                && (1..=5).contains(&o.id)
                && seen.insert((o.provider, o.id)),
            "balance observation binding",
        )?;
        let bound = if matches!(o.id, 2 | 3) {
            BLOCK_LIMIT
        } else {
            VALUE_LIMIT
        };
        if let Some(proof) = &o.proof {
            require(
                proof.length > 0 && proof.length <= bound && proof.sha256 != [0; 32],
                "balance response proof",
            )?;
        } else {
            require(
                matches!(o.selected, Selected::Fault { .. }),
                "missing balance response proof",
            )?;
        }
        require(
            matches!(
                (&o.selected, o.id),
                (Selected::Chain { .. }, 1)
                    | (Selected::Block { .. }, 2 | 3)
                    | (Selected::Amount { .. }, 4 | 5)
                    | (Selected::Fault { .. }, _)
            ),
            "balance response kind",
        )?;
    }
    Ok(match evidence.sample(binding.providers) {
        Ok(sample) => BalanceOutcome::Reading(sample),
        Err(fault) => BalanceOutcome::Fault(fault),
    })
}

#[derive(Clone, Copy)]
enum Call {
    Chain,
    Finalized,
    Canonical(u64),
    Cash([u8; 20], [u8; 32]),
    Shares([u8; 20], InstrumentId, [u8; 32], PositionLedger),
}
impl Call {
    fn id(self) -> u64 {
        match self {
            Self::Chain => 1,
            Self::Finalized => 2,
            Self::Canonical(_) => 3,
            Self::Cash(..) => 4,
            Self::Shares(..) => 5,
        }
    }
    fn bound(self) -> usize {
        if matches!(self, Self::Finalized | Self::Canonical(_)) {
            BLOCK_LIMIT
        } else {
            VALUE_LIMIT
        }
    }
    fn request(self) -> Result<Vec<u8>> {
        let balance = |to, data, hash| {
            serde_json::json!([
                {"to":to,"data":data}, {"blockHash":format!("0x{}",hex::encode(hash)),"requireCanonical":true}
            ])
        };
        let (method, params) = match self {
            Self::Chain => ("eth_chainId", serde_json::json!([])),
            Self::Finalized => (
                "eth_getBlockByNumber",
                serde_json::json!(["finalized", false]),
            ),
            Self::Canonical(n) => (
                "eth_getBlockByNumber",
                serde_json::json!([format!("0x{n:x}"), false]),
            ),
            Self::Cash(maker, hash) => (
                "eth_call",
                balance(
                    PUSD_TOKEN,
                    format!("0x70a08231{:0>64}", hex::encode(maker)),
                    hash,
                ),
            ),
            Self::Shares(maker, token, hash, positions) => (
                "eth_call",
                balance(
                    positions.contract(),
                    format!(
                        "0x00fdd58e{:0>64}{}",
                        hex::encode(maker),
                        hex::encode(token.bytes())
                    ),
                    hash,
                ),
            ),
        };
        serde_json::to_vec(
            &serde_json::json!({"jsonrpc":"2.0","id":self.id(),"method":method,"params":params}),
        )
        .map_err(Error::Json)
    }
    fn select(self, body: &[u8]) -> Result<Selected> {
        let body = std::str::from_utf8(body).map_err(|_| Error::Field("balance UTF-8"))?;
        match self {
            Self::Chain => Ok(Selected::Chain {
                chain_id: quantity(&response::<String>(body, self.id(), self.bound())?)?,
            }),
            Self::Finalized | Self::Canonical(_) => {
                #[derive(Deserialize)]
                struct Block {
                    number: String,
                    hash: String,
                    timestamp: String,
                }
                let b: Block = response(body, self.id(), self.bound())?;
                Ok(Selected::Block {
                    block: BalanceBlock {
                        height: quantity(&b.number)?,
                        hash: bytes(&b.hash)?,
                        timestamp: quantity(&b.timestamp)?,
                    },
                })
            }
            Self::Cash(..) | Self::Shares(..) => Ok(Selected::Amount {
                micros: integer(bytes(&response::<String>(body, self.id(), self.bound())?)?)?,
            }),
        }
    }
}
async fn observe(endpoint: &Endpoint, tls: &TlsConnector, call: Call) -> Observation {
    let mut observation = Observation {
        provider: endpoint.identity,
        id: call.id(),
        proof: None,
        selected: Selected::Fault {
            fault: BalanceRpcFault::Unavailable,
        },
    };
    let attempt = async {
        let request = Request::builder()
            .method("POST")
            .uri(&endpoint.path)
            .header("Host", &endpoint.authority)
            .header("Connection", "close")
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::from(call.request()?)))
            .map_err(|_| Error::Transport("balance request"))?;
        http::request(endpoint, tls, request, call.bound()).await
    }
    .await;
    match attempt {
        Ok(reply) => {
            // Empty bodies are a schema failure, but no fabricated hash proof.
            if !reply.body.is_empty() {
                observation.proof = Some(ResponseProof {
                    sha256: pm_codec::sha256(&reply.body),
                    length: reply.body.len(),
                });
            }
            observation.selected = if reply.status != 200 {
                Selected::Fault {
                    fault: BalanceRpcFault::Http,
                }
            } else {
                call.select(&reply.body).unwrap_or(Selected::Fault {
                    fault: BalanceRpcFault::Encoding,
                })
            };
        }
        Err(error) => {
            observation.selected = Selected::Fault {
                fault: match error {
                    Error::Transport("RPC connect deadline" | "RPC call deadline") => {
                        BalanceRpcFault::Deadline
                    }
                    Error::Transport("RPC body read/bound") => BalanceRpcFault::Bound,
                    _ => BalanceRpcFault::Unavailable,
                },
            }
        }
    }
    observation
}

pub struct BalanceRpc {
    endpoints: [Endpoint; 2],
    binding: BalanceBinding,
}
impl BalanceRpc {
    pub fn new(providers: &[String; 2]) -> Result<Self> {
        Self::for_positions(providers, PositionLedger::Ctf)
    }
    pub fn for_positions(providers: &[String; 2], positions: PositionLedger) -> Result<Self> {
        let [a, b] = providers;
        let (a, b) = (Endpoint::parse(a)?, Endpoint::parse(b)?);
        require(
            a.tls == b.tls && a.identity != b.identity && (!a.tls || a.host != b.host),
            "distinct RPC origins",
        )?;
        // Include all request/timeout/size policy in the versioned commitment;
        // URLs can contain provider secrets and are deliberately not serialized.
        let config = serde_json::to_vec(&serde_json::json!({
            "version":positions.balance_version(),"providers":providers,"chain":137,"cash":PUSD_TOKEN,"shares":positions.contract(),
            "connect_seconds":2,"call_seconds":3,"round_seconds":8,"value_limit":VALUE_LIMIT,"block_limit":BLOCK_LIMIT,
            "pin":"EIP1898-canonical"
        })).map_err(Error::Json)?;
        let binding = BalanceBinding {
            version: positions.balance_version(),
            positions,
            config_sha256: pm_codec::sha256(&config),
            providers: [a.identity, b.identity],
        };
        binding.validate()?;
        Ok(Self {
            endpoints: [a, b],
            binding,
        })
    }
    pub fn binding(&self) -> &BalanceBinding {
        &self.binding
    }

    async fn pair(
        &self,
        tls: &TlsConnector,
        calls: Vec<Call>,
        evidence: &mut BalanceEvidence,
    ) -> Result<()> {
        // Each pair owns its sockets/drivers. JoinSet aborts every unfinished task
        // on drop, including cancellation by the outer round deadline.
        let mut tasks = tokio::task::JoinSet::new();
        for endpoint in self.endpoints.clone() {
            let (tls, calls) = (tls.clone(), calls.clone());
            tasks.spawn(async move {
                let mut observations = Vec::new();
                for call in calls {
                    let o = observe(&endpoint, &tls, call).await;
                    let stop = matches!(o.selected, Selected::Fault { .. })
                        || matches!(o.selected, Selected::Chain { chain_id } if chain_id != 137);
                    observations.push(o);
                    if stop {
                        break;
                    }
                }
                observations
            });
        }
        while let Some(result) = tasks.join_next().await {
            evidence
                .observations
                .extend(result.map_err(|_| Error::Transport("balance task"))?);
        }
        Ok(())
    }
    async fn round(
        &self,
        tls: &TlsConnector,
        maker: [u8; 20],
        token: InstrumentId,
        evidence: &mut BalanceEvidence,
    ) -> Result<()> {
        self.pair(tls, vec![Call::Chain, Call::Finalized], evidence)
            .await?;
        let Ok([a, b]) = evidence.heads(self.binding.providers) else {
            return Ok(());
        };
        self.pair(tls, vec![Call::Canonical(a.height.min(b.height))], evidence)
            .await?;
        let Ok(block) = evidence.canonical(self.binding.providers) else {
            return Ok(());
        };
        self.pair(
            tls,
            vec![
                Call::Cash(maker, block.hash),
                Call::Shares(maker, token, block.hash, self.binding.positions),
            ],
            evidence,
        )
        .await
    }
    /// A round always yields a replayable attempt, even when networking fails.
    /// No provider URL, arbitrary JSON field or provider error text is returned.
    pub fn read(&self, maker: [u8; 20], token: InstrumentId) -> BalanceEvidence {
        let mut evidence = BalanceEvidence {
            positions: self.binding.positions,
            maker,
            token: token.bytes(),
            observations: Vec::new(),
            interrupted: None,
        };
        let outcome = (|| -> Result<_> {
            require(maker != [0; 20], "zero balance maker")?;
            let tls = http::tls()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Transport("balance runtime"))?;
            let result = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    self.round(&tls, maker, token, &mut evidence),
                )
                .await
            });
            runtime.shutdown_background();
            Ok(result)
        })();
        evidence.interrupted = match outcome {
            Ok(Ok(Ok(()))) => None,
            Ok(Err(_)) => Some(BalanceRpcFault::Deadline),
            _ => Some(BalanceRpcFault::Unavailable),
        };
        evidence.observations.sort_by_key(|o| (o.provider, o.id));
        evidence
    }
}

#[cfg(test)]
#[path = "balance_tests.rs"]
mod tests;
