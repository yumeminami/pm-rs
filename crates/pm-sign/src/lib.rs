//! Deterministic V2/V3 EIP-712 encoding, EOA signatures and raw HMAC-SHA256.
//! All integers are unsigned big-endian ABI words. No clocks, entropy or I/O.
//! Expiration belongs to the HTTP envelope, not the V2 signed struct. Callers
//! must durably bind the exact envelope before sending. Crypto primitives use
//! RustCrypto; independent Python fixtures verify digest and signature bytes.
#![no_std]
#![forbid(unsafe_code)]

use k256::ecdsa::SigningKey;
use sha3::{Digest, Keccak256};

mod session;
pub use session::{verify_poly1271_session, POLY_1271_SESSION_SIGNATURE_LEN};

pub type Word = [u8; 32];
const ORDER_TYPE: &[u8] = b"Order(uint256 salt,address maker,address signer,uint256 tokenId,uint256 makerAmount,uint256 takerAmount,uint8 side,uint8 signatureType,uint256 timestamp,bytes32 metadata,bytes32 builder)";
pub const POLY_1271_SIGNATURE_LEN: usize = 65 + 32 + 32 + ORDER_TYPE.len() + 2;

#[derive(Debug, PartialEq, Eq)]
pub enum SignError {
    Key,
    Signature,
    Field,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Domain {
    /// Exchange signing version, distinct from Gamma's market protocol version.
    pub version: u8,
    pub chain_id: u64,
    pub exchange: [u8; 20],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    pub salt: Word,
    pub maker: [u8; 20],
    pub signer: [u8; 20],
    pub token_id: Word,
    pub maker_amount: Word,
    pub taker_amount: Word,
    pub side: u8,
    pub signature_type: u8,
    pub timestamp: Word,
    pub metadata: Word,
    pub builder: Word,
}

pub fn word(bytes: &[u8]) -> Result<Word, SignError> {
    let start = 32usize.checked_sub(bytes.len()).ok_or(SignError::Field)?;
    let mut result = [0; 32];
    result
        .get_mut(start..)
        .ok_or(SignError::Field)?
        .copy_from_slice(bytes);
    Ok(result)
}

pub fn domain_separator(domain: &Domain) -> Result<Word, SignError> {
    let version = match domain.version {
        2 => b"2",
        3 => b"3",
        _ => return Err(SignError::Field),
    };
    let mut domain_hash = Keccak256::new();
    domain_hash.update(Keccak256::digest(
        b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)",
    ));
    domain_hash.update(Keccak256::digest(b"Polymarket CTF Exchange"));
    domain_hash.update(Keccak256::digest(version));
    domain_hash.update(word(&domain.chain_id.to_be_bytes())?);
    domain_hash.update(word(&domain.exchange)?);
    Ok(domain_hash.finalize().into())
}
pub fn order_struct_hash(order: &Order) -> Result<Word, SignError> {
    if order.side > 1 || order.signature_type > 3 {
        return Err(SignError::Field);
    }
    let mut structure = Keccak256::new();
    structure.update(Keccak256::digest(ORDER_TYPE));
    for field in [
        order.salt,
        word(&order.maker)?,
        word(&order.signer)?,
        order.token_id,
        order.maker_amount,
        order.taker_amount,
        word(&[order.side])?,
        word(&[order.signature_type])?,
        order.timestamp,
        order.metadata,
        order.builder,
    ] {
        structure.update(field);
    }
    Ok(structure.finalize().into())
}
fn typed_digest(domain: Word, structure: Word) -> Word {
    Keccak256::new()
        .chain_update([0x19, 0x01])
        .chain_update(domain)
        .chain_update(structure)
        .finalize()
        .into()
}
pub fn order_digest(domain: &Domain, order: &Order) -> Result<Word, SignError> {
    Ok(typed_digest(
        domain_separator(domain)?,
        order_struct_hash(order)?,
    ))
}

pub fn clob_auth_digest(address: &[u8; 20], seconds: &str, nonce: u64) -> Result<Word, SignError> {
    if *address == [0; 20] || seconds.is_empty() || !seconds.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SignError::Field);
    }
    let domain = Keccak256::new()
        .chain_update(Keccak256::digest(
            b"EIP712Domain(string name,string version,uint256 chainId)",
        ))
        .chain_update(Keccak256::digest(b"ClobAuthDomain"))
        .chain_update(Keccak256::digest(b"1"))
        .chain_update(word(&137_u64.to_be_bytes())?)
        .finalize()
        .into();
    let structure = Keccak256::new()
        .chain_update(Keccak256::digest(
            b"ClobAuth(address address,string timestamp,uint256 nonce,string message)",
        ))
        .chain_update(word(address)?)
        .chain_update(Keccak256::digest(seconds.as_bytes()))
        .chain_update(word(&nonce.to_be_bytes())?)
        .chain_update(Keccak256::digest(
            b"This message attests that I control the given wallet",
        ))
        .finalize()
        .into();
    Ok(typed_digest(domain, structure))
}

/// DepositWallet's nested EIP-712 digest differs from the exchange order hash.
/// The wallet is both maker and order signer; its authorizing EOA is separate.
/// See ENGINE_SLICE, Persisted account identity and signing.
pub fn poly1271_digest(domain: &Domain, order: &Order) -> Result<Word, SignError> {
    if order.signature_type != 3 || order.maker != order.signer || order.maker == [0; 20] {
        return Err(SignError::Field);
    }
    let type_hash = Keccak256::new()
        .chain_update(b"TypedDataSign(Order contents,string name,string version,uint256 chainId,address verifyingContract,bytes32 salt)")
        .chain_update(ORDER_TYPE).finalize();
    let mut structure = Keccak256::new().chain_update(type_hash);
    for value in [
        order_struct_hash(order)?,
        Keccak256::digest(b"DepositWallet").into(),
        Keccak256::digest(b"1").into(),
        word(&domain.chain_id.to_be_bytes())?,
        word(&order.signer)?,
        [0; 32],
    ] {
        structure.update(value);
    }
    Ok(typed_digest(
        domain_separator(domain)?,
        structure.finalize().into(),
    ))
}
fn wrap_poly1271(
    domain: &Domain,
    order: &Order,
    inner: &[u8; 65],
) -> Result<[u8; POLY_1271_SIGNATURE_LEN], SignError> {
    let mut result = [0; POLY_1271_SIGNATURE_LEN];
    let mut offset = 0usize;
    let length = u16::try_from(ORDER_TYPE.len())
        .map_err(|_| SignError::Field)?
        .to_be_bytes();
    for part in [
        inner.as_slice(),
        &domain_separator(domain)?,
        &order_struct_hash(order)?,
        ORDER_TYPE,
        &length,
    ] {
        let end = offset.checked_add(part.len()).ok_or(SignError::Field)?;
        result
            .get_mut(offset..end)
            .ok_or(SignError::Field)?
            .copy_from_slice(part);
        offset = end;
    }
    Ok(result)
}
pub fn verify_poly1271(
    domain: &Domain,
    order: &Order,
    signature: &[u8],
    authorizer: &[u8; 20],
) -> Result<(), SignError> {
    if signature.len() != POLY_1271_SIGNATURE_LEN {
        return Err(SignError::Signature);
    }
    let inner = signature
        .get(..65)
        .ok_or(SignError::Signature)?
        .try_into()
        .map_err(|_| SignError::Signature)?;
    verify_eoa(&poly1271_digest(domain, order)?, inner, authorizer)?;
    if signature != wrap_poly1271(domain, order, inner)? {
        return Err(SignError::Signature);
    }
    Ok(())
}

pub struct EoaSigner(SigningKey);

pub fn verify_eoa(digest: &Word, bytes: &[u8; 65], address: &[u8; 20]) -> Result<(), SignError> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
    let signature = Signature::from_slice(bytes.get(..64).ok_or(SignError::Signature)?)
        .map_err(|_| SignError::Signature)?;
    let v = bytes
        .last()
        .ok_or(SignError::Signature)?
        .checked_sub(27)
        .ok_or(SignError::Signature)?;
    if v > 1 || signature.normalize_s() != signature {
        return Err(SignError::Signature);
    }
    let recovery = RecoveryId::from_byte(v).ok_or(SignError::Signature)?;
    let key = VerifyingKey::recover_from_prehash(digest, &signature, recovery)
        .map_err(|_| SignError::Signature)?;
    let public = key.to_sec1_point(false);
    let hash = Keccak256::digest(public.as_bytes().get(1..).ok_or(SignError::Signature)?);
    if hash.get(12..) == Some(address.as_slice()) {
        Ok(())
    } else {
        Err(SignError::Signature)
    }
}

impl EoaSigner {
    pub fn sign_poly1271(
        &self,
        domain: &Domain,
        order: &Order,
    ) -> Result<[u8; POLY_1271_SIGNATURE_LEN], SignError> {
        wrap_poly1271(domain, order, &self.sign(&poly1271_digest(domain, order)?)?)
    }
    pub fn new(key: &[u8; 32]) -> Result<Self, SignError> {
        SigningKey::from_slice(key)
            .map(Self)
            .map_err(|_| SignError::Key)
    }

    pub fn address(&self) -> Result<[u8; 20], SignError> {
        let public = self.0.verifying_key().to_sec1_point(false);
        let digest = Keccak256::digest(public.as_bytes().get(1..).ok_or(SignError::Key)?);
        digest
            .get(12..)
            .ok_or(SignError::Key)?
            .try_into()
            .map_err(|_| SignError::Key)
    }

    pub fn sign(&self, digest: &Word) -> Result<[u8; 65], SignError> {
        let (signature, recovery) = self.0.sign_prehash_recoverable(digest);
        let mut result = [0; 65];
        result
            .get_mut(..64)
            .ok_or(SignError::Signature)?
            .copy_from_slice(&signature.to_bytes());
        *result.last_mut().ok_or(SignError::Signature)? = recovery
            .to_byte()
            .checked_add(27)
            .ok_or(SignError::Signature)?;
        Ok(result)
    }
}

/// Sign the exact timestamp + method + path + outbound body. Base64 belongs to
/// the HTTP edge; this primitive never serializes or normalizes the request.
pub fn hmac(secret: &[u8], parts: &[&[u8]]) -> Result<Word, SignError> {
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret).map_err(|_| SignError::Key)?;
    for part in parts {
        mac.update(part);
    }
    Ok(mac.finalize().into_bytes().into())
}
