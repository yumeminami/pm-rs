//! Deterministic V2 EIP-712 encoding, EOA signatures and raw HMAC-SHA256.
//! All integers are unsigned big-endian ABI words. No clocks, entropy or I/O.
//! Expiration belongs to the HTTP envelope, not the V2 signed struct. Callers
//! must persist the exact envelope before sending. Crypto primitives use
//! RustCrypto; independent Python fixtures verify digest and signature bytes.
#![no_std]
#![forbid(unsafe_code)]

use k256::ecdsa::SigningKey;
use sha3::{Digest, Keccak256};

pub type Word = [u8; 32];

#[derive(Debug, PartialEq, Eq)]
pub enum SignError {
    Key,
    Signature,
    Field,
}

pub struct Domain {
    pub chain_id: u64,
    pub exchange: [u8; 20],
}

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

pub fn order_digest(domain: &Domain, order: &Order) -> Result<Word, SignError> {
    if order.side > 1 || order.signature_type > 3 {
        return Err(SignError::Field);
    }
    let mut domain_hash = Keccak256::new();
    domain_hash.update(Keccak256::digest(
        b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)",
    ));
    domain_hash.update(Keccak256::digest(b"Polymarket CTF Exchange"));
    domain_hash.update(Keccak256::digest(b"2"));
    domain_hash.update(word(&domain.chain_id.to_be_bytes())?);
    domain_hash.update(word(&domain.exchange)?);
    let mut structure = Keccak256::new();
    structure.update(Keccak256::digest(b"Order(uint256 salt,address maker,address signer,uint256 tokenId,uint256 makerAmount,uint256 takerAmount,uint8 side,uint8 signatureType,uint256 timestamp,bytes32 metadata,bytes32 builder)"));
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
    Ok(Keccak256::new()
        .chain_update([0x19, 0x01])
        .chain_update(domain_hash.finalize())
        .chain_update(structure.finalize())
        .finalize()
        .into())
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
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret).map_err(|_| SignError::Key)?;
    for part in parts {
        mac.update(part);
    }
    Ok(mac.finalize().into_bytes().into())
}
