//! Bounded, fixed read calls at an already qualified finalized balance block.
use crate::{
    authorization::{address, Observation, Proof, Selected, CODE_LIMIT, VALUE_LIMIT},
    http::{self, Endpoint},
    receipts::{bytes, quantity, response},
    require, AuthorizationBinding, AuthorizationChallenge, AuthorizationEvidence, BalanceRpc,
    BalanceRpcFault, Error, PositionLedger, Result, NEG_RISK_ADAPTER, PUSD_TOKEN,
};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use std::time::Duration;
use tokio_rustls::TlsConnector;

#[derive(Clone)]
struct Call {
    id: u64,
    body: Vec<u8>,
}
impl Call {
    fn bound(&self) -> usize {
        if self.id == 2 {
            CODE_LIMIT
        } else {
            VALUE_LIMIT
        }
    }
    fn new(id: u64, challenge: &AuthorizationChallenge) -> Result<Self> {
        let context = challenge.receipt.context;
        let pin = serde_json::json!({"blockHash":format!("0x{}",hex::encode(context.block.hash)),"requireCanonical":true});
        let maker = format!("0x{}", hex::encode(context.maker));
        let (method, params) = match id {
            1 => ("eth_chainId", serde_json::json!([])),
            2 => ("eth_getCode", serde_json::json!([maker, pin])),
            3 => {
                // isValidSignature(bytes32,bytes): two-word head then length,
                // signature and zero ABI tail padding. The signature is always
                // the non-executable zero-amount challenge constructed above.
                let mut data = vec![0x16, 0x26, 0xba, 0x7e];
                data.extend(challenge.receipt.digest);
                data.extend(pm_sign::word(&[64]).map_err(|_| Error::Field("challenge offset"))?);
                data.extend(
                    pm_sign::word(&challenge.signature.len().to_be_bytes())
                        .map_err(|_| Error::Field("challenge length"))?,
                );
                data.extend(&challenge.signature);
                let padding = 32usize.saturating_sub(challenge.signature.len() % 32) % 32;
                data.extend(std::iter::repeat_n(0, padding));
                (
                    "eth_call",
                    serde_json::json!([
                        {"from":format!("0x{}",hex::encode(context.exchange)),"to":maker,"data":format!("0x{}",hex::encode(data))},pin
                    ]),
                )
            }
            4..=7 => {
                let spender = if id >= 6 {
                    address(NEG_RISK_ADAPTER)?
                } else {
                    context.exchange
                };
                let (to, selector) = if matches!(id, 4 | 6) {
                    (PUSD_TOKEN, "dd62ed3e")
                } else {
                    (context.positions()?.contract(), "e985e9c5")
                };
                let data = format!(
                    "0x{selector}{:0>64}{:0>64}",
                    hex::encode(context.maker),
                    hex::encode(spender)
                );
                ("eth_call", serde_json::json!([{"to":to,"data":data},pin]))
            }
            _ => return Err(Error::Field("authorization call")),
        };
        Ok(Self {
            id,
            body: serde_json::to_vec(
                &serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .map_err(Error::Json)?,
        })
    }
    fn select(&self, body: &[u8]) -> Result<Selected> {
        let text = std::str::from_utf8(body).map_err(|_| Error::Field("authorization UTF-8"))?;
        let result: String = response(text, self.id, self.bound())?;
        match self.id {
            1 => Ok(Selected::Chain {
                chain_id: quantity(&result)?,
            }),
            2 => {
                let code = hex::decode(
                    result
                        .strip_prefix("0x")
                        .ok_or(Error::Field("authorization code prefix"))?,
                )
                .map_err(|_| Error::Field("authorization code encoding"))?;
                require(code.len() <= 32_000, "authorization code bound")?;
                Ok(Selected::Code {
                    length: code.len(),
                    sha256: pm_codec::sha256(&code),
                })
            }
            _ => Ok(Selected::Word {
                word: bytes(&result)?,
            }),
        }
    }
}
async fn observe(endpoint: &Endpoint, tls: &TlsConnector, call: &Call) -> Observation {
    let mut observation = Observation {
        provider: endpoint.identity,
        id: call.id,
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
            .body(Full::new(Bytes::from(call.body.clone())))
            .map_err(|_| Error::Transport("authorization request"))?;
        http::request(endpoint, tls, request, call.bound()).await
    }
    .await;
    match attempt {
        Ok(reply) => {
            if !reply.body.is_empty() {
                observation.proof = Some(Proof {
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

pub struct AuthorizationRpc {
    endpoints: [Endpoint; 2],
    binding: AuthorizationBinding,
}
impl AuthorizationRpc {
    pub fn new(providers: &[String; 2]) -> Result<Self> {
        Self::for_wallet_signer(providers, crate::WalletSigner::Owner)
    }
    pub fn for_wallet_signer(
        providers: &[String; 2],
        wallet_signer: crate::WalletSigner,
    ) -> Result<Self> {
        Self::for_positions(providers, wallet_signer, PositionLedger::Ctf)
    }
    pub fn for_positions(
        providers: &[String; 2],
        wallet_signer: crate::WalletSigner,
        positions: PositionLedger,
    ) -> Result<Self> {
        let balances = BalanceRpc::for_positions(providers, positions)?
            .binding()
            .clone();
        let mut policy = serde_json::json!({
            "version":1,"balances":balances,"chain":137,"cash":PUSD_TOKEN,"shares":positions.contract(),
            "negative_risk_adapter":NEG_RISK_ADAPTER,"challenge":"zero-amount-owner-v1",
            "calls":["chainId","getCode","isValidSignature","allowance","isApprovedForAll"],
            "connect_seconds":2,"call_seconds":3,"round_seconds":8,"value_limit":VALUE_LIMIT,"code_limit":CODE_LIMIT,
            "pin":"EIP1898-canonical-qualified-balance-block"
        });
        if !positions.is_ctf() {
            let object = policy
                .as_object_mut()
                .ok_or(Error::Field("authorization policy"))?;
            object.insert("negative_risk_adapter".into(), serde_json::Value::Null);
            object.insert("exchange".into(), serde_json::json!(crate::EXCHANGE_V3));
            object.insert("domain_version".into(), serde_json::json!(3));
        }
        if !wallet_signer.is_owner() {
            let object = policy
                .as_object_mut()
                .ok_or(Error::Field("authorization policy"))?;
            object.insert("version".into(), serde_json::json!(2));
            object.insert(
                "challenge".into(),
                serde_json::json!("zero-amount-session-v2"),
            );
        }
        let config = serde_json::to_vec(&policy).map_err(Error::Json)?;
        let binding = AuthorizationBinding {
            version: wallet_signer.authorization_version(),
            balances,
            config_sha256: pm_codec::sha256(&config),
        };
        binding.validate()?;
        let [a, b] = providers;
        Ok(Self {
            endpoints: [Endpoint::parse(a)?, Endpoint::parse(b)?],
            binding,
        })
    }
    pub fn binding(&self) -> &AuthorizationBinding {
        &self.binding
    }
    async fn round(
        &self,
        tls: &TlsConnector,
        challenge: &AuthorizationChallenge,
        evidence: &mut AuthorizationEvidence,
    ) -> Result<()> {
        let calls: Vec<_> = challenge
            .receipt
            .context
            .ids()?
            .into_iter()
            .map(|id| Call::new(id, challenge))
            .collect::<Result<_>>()?;
        // No shared mutable account state. Each task owns its connection and
        // bounded call list; dropping JoinSet aborts children on round timeout.
        let mut tasks = tokio::task::JoinSet::new();
        for endpoint in self.endpoints.clone() {
            let (tls, calls) = (tls.clone(), calls.clone());
            tasks.spawn(async move {
                let mut observations = Vec::new();
                for call in calls {
                    let o = observe(&endpoint, &tls, &call).await;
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
                .extend(result.map_err(|_| Error::Transport("authorization task"))?);
        }
        Ok(())
    }
    pub fn read(&self, challenge: &AuthorizationChallenge) -> AuthorizationEvidence {
        let mut evidence = AuthorizationEvidence {
            challenge: challenge.receipt.clone(),
            observations: Vec::new(),
            interrupted: None,
        };
        let attempt = (|| -> Result<_> {
            require(
                challenge
                    .receipt
                    .context
                    .wallet_signer
                    .authorization_version()
                    == self.binding.version,
                "authorization signer policy differs",
            )?;
            require(
                challenge.receipt.context.positions()? == self.binding.balances.positions,
                "authorization position ledger differs",
            )?;
            let tls = http::tls()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Transport("authorization runtime"))?;
            let outcome = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    self.round(&tls, challenge, &mut evidence),
                )
                .await
            });
            runtime.shutdown_background();
            Ok(outcome)
        })();
        evidence.interrupted = match attempt {
            Ok(Ok(Ok(()))) => None,
            Ok(Err(_)) => Some(BalanceRpcFault::Deadline),
            _ => Some(BalanceRpcFault::Unavailable),
        };
        evidence.observations.sort_by_key(|o| (o.provider, o.id));
        evidence
    }
}

#[cfg(test)]
#[path = "authorization_rpc_tests.rs"]
mod tests;
