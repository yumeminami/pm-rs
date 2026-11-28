//! Fixed zero-amount challenges and selected authorization evidence. No
//! transaction or arbitrary calldata capability. See ENGINE_SLICE.md.
use crate::{require, BalanceBinding, BalanceBlock, BalanceRpcFault, Error, Result};
use pm_sign::{Domain, EoaSigner, Order, Word};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const NEG_RISK_ADAPTER: &str = "0xd91e80cf2e7be2e162c6513ced06f1dd0da35296";
pub(crate) const VALUE_LIMIT: usize = 4096;
pub(crate) const CODE_LIMIT: usize = 65_536;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationBinding {
    pub version: u8,
    pub config_sha256: Word,
    pub balances: BalanceBinding,
}
impl AuthorizationBinding {
    pub fn validate(&self) -> Result<()> {
        self.balances.validate()?;
        require(
            self.version == 1 && self.config_sha256 != [0; 32],
            "authorization binding",
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationContext {
    pub exchange: [u8; 20],
    pub maker: [u8; 20],
    pub signer: [u8; 20],
    pub signature_type: u8,
    pub token: Word,
    pub block: BalanceBlock,
    pub generation: u64,
}
impl AuthorizationContext {
    pub fn validate(&self) -> Result<()> {
        require(
            matches!(self.signature_type, 0 | 3)
                && self.maker != [0; 20]
                && self.signer != [0; 20]
                && (self.signature_type == 3 || self.maker == self.signer)
                && self.block.hash != [0; 32]
                && self.generation != 0,
            "authorization context",
        )?;
        require(
            self.exchange == address(crate::CTF_EXCHANGE)?
                || self.exchange == address(crate::NEG_RISK_EXCHANGE)?,
            "authorization exchange",
        )
    }
    pub(crate) fn negative_risk(&self) -> Result<bool> {
        Ok(self.exchange == address(crate::NEG_RISK_EXCHANGE)?)
    }
    pub(crate) fn ids(&self) -> Result<Vec<u64>> {
        let mut ids = vec![1];
        if self.signature_type == 3 {
            ids.extend([2, 3]);
        }
        ids.extend([4, 5]);
        if self.negative_risk()? {
            ids.extend([6, 7]);
        }
        Ok(ids)
    }
    fn domain(&self) -> Domain {
        Domain {
            chain_id: 137,
            exchange: self.exchange,
        }
    }
    fn order(&self) -> Result<Order> {
        self.validate()?;
        // Neither amount is caller-controlled. Trading._validateOrder rejects
        // makerAmount == 0 before any matching path can transfer assets.
        Ok(Order {
            salt: self.block.hash,
            maker: self.maker,
            signer: if self.signature_type == 3 {
                self.maker
            } else {
                self.signer
            },
            token_id: self.token,
            maker_amount: [0; 32],
            taker_amount: [0; 32],
            side: 0,
            signature_type: self.signature_type,
            timestamp: pm_sign::word(&self.generation.to_be_bytes())
                .map_err(|_| Error::Field("challenge generation"))?,
            metadata: pm_codec::sha256(b"pm-rs-zero-amount-authorization-v1"),
            builder: [0; 32],
        })
    }
    pub fn digest(&self) -> Result<Word> {
        pm_sign::order_digest(&self.domain(), &self.order()?)
            .map_err(|_| Error::Field("challenge digest"))
    }
}
pub(crate) fn address(text: &str) -> Result<[u8; 20]> {
    crate::receipts::bytes(text)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChallengeReceipt {
    pub context: AuthorizationContext,
    pub digest: Word,
    pub signature_sha256: Word,
    pub signature_len: usize,
}
impl ChallengeReceipt {
    fn validate(&self, expected: &AuthorizationContext) -> Result<()> {
        require(
            self.context == *expected
                && self.digest == expected.digest()?
                && self.signature_sha256 != [0; 32]
                && self.signature_len
                    == if expected.signature_type == 3 {
                        pm_sign::POLY_1271_SIGNATURE_LEN
                    } else {
                        65
                    },
            "challenge receipt binding",
        )
    }
}
/// Non-serializable, non-Debug and constructible only by signing a fixed
/// non-executable challenge. It cannot carry an externally supplied order.
pub struct AuthorizationChallenge {
    pub(crate) receipt: ChallengeReceipt,
    pub(crate) signature: Vec<u8>,
}
impl AuthorizationChallenge {
    pub fn new(context: AuthorizationContext, signer: &EoaSigner) -> Result<Self> {
        context.validate()?;
        require(
            signer
                .address()
                .map_err(|_| Error::Field("challenge signer"))?
                == context.signer,
            "challenge signer mismatch",
        )?;
        let digest = context.digest()?;
        let signature = if context.signature_type == 3 {
            let order = context.order()?;
            let signature = signer
                .sign_poly1271(&context.domain(), &order)
                .map_err(|_| Error::Field("challenge signature"))?;
            pm_sign::verify_poly1271(&context.domain(), &order, &signature, &context.signer)
                .map_err(|_| Error::Field("challenge recovery"))?;
            signature.to_vec()
        } else {
            let signature = signer
                .sign(&digest)
                .map_err(|_| Error::Field("challenge signature"))?;
            pm_sign::verify_eoa(&digest, &signature, &context.signer)
                .map_err(|_| Error::Field("challenge recovery"))?;
            signature.to_vec()
        };
        Ok(Self {
            receipt: ChallengeReceipt {
                context,
                digest,
                signature_sha256: pm_codec::sha256(&signature),
                signature_len: signature.len(),
            },
            signature,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "value", deny_unknown_fields)]
pub(crate) enum Selected {
    Chain { chain_id: u64 },
    Code { length: usize, sha256: Word },
    Word { word: Word },
    Fault { fault: BalanceRpcFault },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Observation {
    pub provider: Word,
    pub id: u64,
    pub proof: Option<Proof>,
    pub selected: Selected,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    pub sha256: Word,
    pub length: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationEvidence {
    pub(crate) challenge: ChallengeReceipt,
    pub(crate) observations: Vec<Observation>,
    pub(crate) interrupted: Option<BalanceRpcFault>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationReading {
    pub wallet_valid: bool,
    pub buy_allowance: Word,
    pub sell_approved: bool,
}
impl AuthorizationReading {
    pub fn cash_cap(&self) -> i64 {
        // A uint256 max approval is ordinary. Never wrap or reject it as an
        // i64; clamp at the engine's representable money boundary instead.
        let mut low = [0; 8];
        if let Some(bytes) = self.buy_allowance.get(24..) {
            low.copy_from_slice(bytes);
        }
        if self
            .buy_allowance
            .get(..24)
            .is_some_and(|b| b.iter().any(|v| *v != 0))
        {
            i64::MAX
        } else {
            i64::try_from(u64::from_be_bytes(low)).unwrap_or(i64::MAX)
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorizationOutcome {
    Reading(AuthorizationReading),
    Fault(BalanceRpcFault),
}

type Checked<T> = std::result::Result<T, BalanceRpcFault>;
impl AuthorizationEvidence {
    fn value(&self, provider: Word, id: u64) -> Checked<&Selected> {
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
    fn agreed(&self, providers: [Word; 2], id: u64) -> Checked<&Selected> {
        let [a, b] = providers;
        let (a, b) = (self.value(a, id)?, self.value(b, id)?);
        if a != b {
            return Err(BalanceRpcFault::Disagree);
        }
        Ok(a)
    }
    fn word(&self, providers: [Word; 2], id: u64) -> Checked<Word> {
        match self.agreed(providers, id)? {
            Selected::Word { word } => Ok(*word),
            _ => Err(BalanceRpcFault::Encoding),
        }
    }
    fn reading(&self, binding: &AuthorizationBinding) -> Checked<AuthorizationReading> {
        if let Some(fault) = self.interrupted {
            return Err(fault);
        }
        let providers = binding.balances.providers;
        for provider in providers {
            if !matches!(self.value(provider, 1)?, Selected::Chain { chain_id: 137 }) {
                return Err(BalanceRpcFault::WrongChain);
            }
        }
        let context = self.challenge.context;
        let wallet_valid = if context.signature_type == 3 {
            let code =
                matches!(self.agreed(providers, 2)?, Selected::Code { length, .. } if *length > 0);
            let mut magic = [0; 32];
            magic
                .get_mut(..4)
                .ok_or(BalanceRpcFault::Encoding)?
                .copy_from_slice(&[0x16, 0x26, 0xba, 0x7e]);
            let signature = self.word(providers, 3)?;
            if signature.get(4..).is_none_or(|b| b.iter().any(|v| *v != 0)) {
                return Err(BalanceRpcFault::Encoding);
            }
            code && signature == magic
        } else {
            true
        };
        let boolean = |id| -> Checked<bool> {
            let word = self.word(providers, id)?;
            if word == [0; 32] {
                return Ok(false);
            }
            let mut one = [0; 32];
            *one.last_mut().ok_or(BalanceRpcFault::Encoding)? = 1;
            if word == one {
                Ok(true)
            } else {
                Err(BalanceRpcFault::Encoding)
            }
        };
        let mut buy_allowance = self.word(providers, 4)?;
        let mut sell_approved = boolean(5)?;
        if context
            .negative_risk()
            .map_err(|_| BalanceRpcFault::Encoding)?
        {
            buy_allowance = buy_allowance.min(self.word(providers, 6)?);
            sell_approved &= boolean(7)?;
        }
        Ok(AuthorizationReading {
            wallet_valid,
            buy_allowance,
            sell_approved,
        })
    }
}
pub fn verify_authorizations(
    evidence: &AuthorizationEvidence,
    binding: &AuthorizationBinding,
    expected: &AuthorizationContext,
) -> Result<AuthorizationOutcome> {
    binding.validate()?;
    evidence.challenge.validate(expected)?;
    let ids = expected.ids()?;
    require(
        evidence.observations.len() <= 14,
        "authorization observation bound",
    )?;
    require(
        matches!(
            evidence.interrupted,
            None | Some(BalanceRpcFault::Unavailable | BalanceRpcFault::Deadline)
        ),
        "authorization interrupted class",
    )?;
    let mut seen = BTreeSet::new();
    for o in &evidence.observations {
        require(
            binding.balances.providers.contains(&o.provider)
                && ids.contains(&o.id)
                && seen.insert((o.provider, o.id)),
            "authorization observation binding",
        )?;
        if let Some(proof) = &o.proof {
            require(
                proof.sha256 != [0; 32]
                    && proof.length > 0
                    && proof.length <= if o.id == 2 { CODE_LIMIT } else { VALUE_LIMIT },
                "authorization response proof",
            )?;
        } else {
            require(
                matches!(o.selected, Selected::Fault { .. }),
                "missing authorization proof",
            )?;
        }
        require(
            matches!(
                (&o.selected, o.id),
                (Selected::Chain { .. }, 1)
                    | (Selected::Code { .. }, 2)
                    | (Selected::Word { .. }, 3..=7)
                    | (Selected::Fault { .. }, _)
            ),
            "authorization response kind",
        )?;
        if let Selected::Code { length, sha256 } = &o.selected {
            require(
                *length <= 32_000
                    && *sha256 != [0; 32]
                    && (*length != 0 || *sha256 == pm_codec::sha256(&[])),
                "authorization code proof",
            )?;
        }
    }
    Ok(match evidence.reading(binding) {
        Ok(r) => AuthorizationOutcome::Reading(r),
        Err(f) => AuthorizationOutcome::Fault(f),
    })
}

#[cfg(test)]
#[path = "authorization_tests.rs"]
mod tests;
