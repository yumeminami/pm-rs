//! Public account identity is journal-owned. Only the signer thread loads a key.
//! See ENGINE_SLICE, Persisted account identity and signing.
use crate::{model::Input, require, Error, Result};
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, path::PathBuf};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub protocol_version: u8,
    pub chain_id: u64,
    pub exchange: [u8; 20],
    pub signature_type: u8,
    #[serde(default, skip_serializing_if = "pm_venue::WalletSigner::is_owner")]
    pub wallet_signer: pm_venue::WalletSigner,
    pub maker: [u8; 20],
    pub signer: [u8; 20],
    pub builder: [u8; 32],
    pub metadata: [u8; 32],
}
fn fixed<const N: usize>(value: &str) -> Result<[u8; N]> {
    hex::decode(
        value
            .strip_prefix("0x")
            .ok_or(Error::Invalid("identity hex prefix"))?,
    )
    .map_err(|_| Error::Invalid("identity hex"))?
    .try_into()
    .map_err(|_| Error::Invalid("identity hex width"))
}
impl Identity {
    pub fn legacy() -> Result<Self> {
        let signer = fixed("0x1a642f0e3c3af545e7acbd38b07251b3990914f1")?;
        Ok(Self {
            protocol_version: 2,
            chain_id: 137,
            exchange: fixed(pm_venue::CTF_EXCHANGE)?,
            signature_type: 0,
            wallet_signer: pm_venue::WalletSigner::Owner,
            maker: signer,
            signer,
            builder: [0; 32],
            metadata: [0; 32],
        })
    }
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Config {
            protocol_version: u8,
            chain_id: u64,
            exchange: String,
            signature_type: u8,
            #[serde(default)]
            wallet_signer: pm_venue::WalletSigner,
            maker: String,
            signer: String,
            #[serde(default)]
            builder: Option<String>,
            #[serde(default)]
            metadata: Option<String>,
        }
        let config: Config =
            serde_json::from_slice(bytes).map_err(|_| Error::Invalid("identity JSON"))?;
        let result = Self {
            protocol_version: config.protocol_version,
            chain_id: config.chain_id,
            exchange: fixed(&config.exchange)?,
            signature_type: config.signature_type,
            wallet_signer: config.wallet_signer,
            maker: fixed(&config.maker)?,
            signer: fixed(&config.signer)?,
            builder: config
                .builder
                .as_deref()
                .map(fixed)
                .transpose()?
                .unwrap_or([0; 32]),
            metadata: config
                .metadata
                .as_deref()
                .map(fixed)
                .transpose()?
                .unwrap_or([0; 32]),
        };
        result.validate()?;
        Ok(result)
    }
    pub fn validate(&self) -> Result<()> {
        self.validate_for_chain(137)
    }
    pub(crate) fn validate_for_chain(&self, chain_id: u64) -> Result<()> {
        self.wallet_signer.signature_len(self.signature_type)?;
        require(
            self.protocol_version == self.positions()?.domain_version()
                && self.chain_id == chain_id,
            "unsupported account protocol/chain",
        )?;
        require(
            matches!(self.signature_type, 0 | 3) && self.maker != [0; 20] && self.signer != [0; 20],
            "account signing identity",
        )?;
        require(
            self.signature_type == 3 || self.maker == self.signer,
            "EOA maker differs from signer",
        )
    }
    pub fn order_signer(&self) -> [u8; 20] {
        if self.signature_type == 3 {
            self.maker
        } else {
            self.signer
        }
    }
    pub fn domain(&self) -> pm_sign::Domain {
        pm_sign::Domain {
            version: self.protocol_version,
            chain_id: self.chain_id,
            exchange: self.exchange,
        }
    }
    pub fn positions(&self) -> Result<pm_venue::PositionLedger> {
        Ok(pm_venue::PositionLedger::for_exchange(self.exchange)?)
    }
    pub fn receipt_prefix(&self) -> &'static str {
        if self.protocol_version == 3 {
            "exchange-v3:137:0x"
        } else {
            "ctf-v2:137:0x"
        }
    }
    pub fn summary(&self) -> serde_json::Value {
        let mut value = serde_json::json!({"protocol_version":self.protocol_version,"chain_id":self.chain_id,
            "exchange":format!("0x{}",hex::encode(self.exchange)),"signature_type":self.signature_type,
            "maker":format!("0x{}",hex::encode(self.maker)),"signer":format!("0x{}",hex::encode(self.signer)),
            "builder":format!("0x{}",hex::encode(self.builder)),"metadata":format!("0x{}",hex::encode(self.metadata))});
        if let Some(object) = value
            .as_object_mut()
            .filter(|_| !self.wallet_signer.is_owner())
        {
            object.insert(
                "wallet_signer".into(),
                serde_json::json!(self.wallet_signer),
            );
        }
        value
    }
}

fn credential_signer() -> Result<pm_sign::EoaSigner> {
    let directory = std::env::var_os("CREDENTIALS_DIRECTORY")
        .ok_or(Error::Invalid("missing signing credential directory"))?;
    let path = PathBuf::from(directory).join("pm-signing-key");
    // Reject devices, FIFOs and symlinks before open can block. The credential
    // directory is operator-owned; recheck the opened descriptor as well.
    require(
        fs::symlink_metadata(&path)?.is_file(),
        "signing credential must be a regular file",
    )?;
    let file = fs::File::open(path)?;
    let metadata = file.metadata()?;
    require(
        metadata.is_file(),
        "signing credential must be a regular file",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        require(
            metadata.permissions().mode() & 0o077 == 0,
            "signing credential must be private",
        )?;
    }
    read_signer(&mut &file)
}

pub(crate) fn read_signer(source: &mut impl Read) -> Result<pm_sign::EoaSigner> {
    // Fixed capacity prevents reallocating a secret-bearing Vec while reading.
    let mut bytes = Zeroizing::new([0u8; 69]);
    let mut used = 0usize;
    loop {
        let tail = bytes
            .get_mut(used..)
            .ok_or(Error::Invalid("signing credential bound"))?;
        if tail.is_empty() {
            return Err(Error::Invalid("signing credential bound"));
        }
        let read = source.read(tail)?;
        if read == 0 {
            break;
        }
        used = used
            .checked_add(read)
            .ok_or(Error::Invalid("signing credential bound"))?;
    }
    let text = std::str::from_utf8(
        bytes
            .get(..used)
            .ok_or(Error::Invalid("signing credential length"))?,
    )
    .map_err(|_| Error::Invalid("signing credential encoding"))?
    .trim_end_matches(['\r', '\n']);
    let text = text.strip_prefix("0x").unwrap_or(text);
    require(text.len() == 64, "signing credential length")?;
    let mut key = Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(text, key.as_mut())
        .map_err(|_| Error::Invalid("signing credential encoding"))?;
    Ok(pm_sign::EoaSigner::new(&key)?)
}

pub fn prepare(
    input: Input,
    identity: Identity,
    configured: bool,
    owner: Option<String>,
) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    // spawn + join forms a single bounded handoff. No secret crosses the join;
    // the key and zeroizing file buffers are dropped on the signer thread.
    std::thread::Builder::new()
        .name("pm-signer".into())
        .spawn(move || {
            let signer = if configured {
                credential_signer()?
            } else {
                pm_sign::EoaSigner::new(&[1; 32])?
            };
            require(
                signer.address()? == identity.signer,
                "signing credential differs from account",
            )?;
            match owner {
                Some(owner) => crate::wire::build_for_owner(&input, &identity, &signer, &owner),
                None => crate::wire::build_for(&input, &identity, &signer),
            }
        })?
        .join()
        .map_err(|_| Error::Invalid("signer thread failed"))?
}

#[cfg(feature = "auto-strategy")]
pub(super) type SignedWire = (Vec<u8>, [u8; 32], [u8; 32]);

#[cfg(all(unix, feature = "auto-strategy"))]
pub(super) struct OrderSigner {
    jobs: Option<std::sync::mpsc::SyncSender<(Input, bool)>>,
    results: std::sync::mpsc::Receiver<(Input, SignedWire, bool)>,
    ready: std::collections::VecDeque<(Input, SignedWire, bool)>,
    worker: Option<std::thread::JoinHandle<()>>,
    pub hits: u64,
    pub ahead_hits: u64,
    pub misses: u64,
    last_warm_slot: Option<u64>,
}

#[cfg(all(unix, feature = "auto-strategy"))]
impl OrderSigner {
    pub fn start(identity: Identity, owner: String) -> Result<Self> {
        use std::sync::mpsc;
        let (jobs, work) = mpsc::sync_channel::<(Input, bool)>(4);
        let (completed, results) = mpsc::sync_channel(4);
        let worker = std::thread::Builder::new()
            .name("pm-wvm-signer".into())
            .spawn(move || {
                let Ok(signer) = credential_signer() else {
                    return;
                };
                if signer.address().ok() != Some(identity.signer) {
                    return;
                }
                while let Ok((input, ahead)) = work.recv() {
                    if let Ok(signed) =
                        crate::wire::build_for_owner(&input, &identity, &signer, &owner)
                    {
                        // A slow consumer can fall back to normal signing.
                        let _ = completed.try_send((input, signed, ahead));
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            results,
            ready: std::collections::VecDeque::new(),
            worker: Some(worker),
            hits: 0,
            ahead_hits: 0,
            misses: 0,
            last_warm_slot: None,
        })
    }

    pub fn queue(&self, input: Input, ahead: bool) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.try_send((input, ahead));
        }
    }

    pub fn wants_next_slot(&mut self, now: u64) -> bool {
        let slot = now / 1_000;
        if self.last_warm_slot == Some(slot) {
            return false;
        }
        self.last_warm_slot = Some(slot);
        true
    }

    pub fn take(&mut self, input: &Input) -> Option<SignedWire> {
        while let Ok(result) = self.results.try_recv() {
            if self.ready.len() == 4 {
                self.ready.pop_front();
            }
            self.ready.push_back(result);
        }
        self.ready
            .retain(|(candidate, _, _)| candidate.id >= input.id);
        let index = self
            .ready
            .iter()
            .position(|(candidate, _, ahead)| candidate == input && *ahead)
            .or_else(|| {
                self.ready
                    .iter()
                    .position(|(candidate, _, _)| candidate == input)
            });
        if let Some((_, wire, ahead)) = index.and_then(|index| self.ready.remove(index)) {
            self.ready.retain(|(candidate, _, _)| candidate != input);
            self.hits = self.hits.saturating_add(1);
            if ahead {
                self.ahead_hits = self.ahead_hits.saturating_add(1);
            }
            Some(wire)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }
}

#[cfg(all(unix, feature = "auto-strategy"))]
impl Drop for OrderSigner {
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(feature = "auto-strategy")]
pub(super) fn prepare_pair(
    [a, b]: [Input; 2],
    identity: Identity,
    owner: String,
) -> Result<[SignedWire; 2]> {
    std::thread::Builder::new()
        .name("pm-pair-signer".into())
        .spawn(move || {
            let signer = credential_signer()?;
            Ok([
                crate::wire::build_for_owner(&a, &identity, &signer, &owner)?,
                crate::wire::build_for_owner(&b, &identity, &signer, &owner)?,
            ])
        })?
        .join()
        .map_err(|_| Error::Invalid("pair signer thread failed"))?
}

pub fn authorization_challenge(
    context: pm_venue::AuthorizationContext,
) -> Result<pm_venue::AuthorizationChallenge> {
    std::thread::Builder::new()
        .name("pm-signer".into())
        .spawn(move || {
            let signer = credential_signer()?;
            Ok(pm_venue::AuthorizationChallenge::new(context, &signer)?)
        })?
        .join()
        .map_err(|_| Error::Invalid("signer thread failed"))?
}
