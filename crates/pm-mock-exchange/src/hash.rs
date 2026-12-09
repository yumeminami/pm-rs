//! Independent EIP-712 V2 encoding (live since 2026-04-28).
//! The signed type is
//! `Order(uint256 salt,address maker,address signer,uint256 tokenId,uint256 makerAmount,uint256 takerAmount,uint8 side,uint8 signatureType,uint256 timestamp,bytes32 metadata,bytes32 builder)`.
//! Its Solidity type hash is `0xbb86318a2138f5fa8ae32fbe8e659f8fcf13cc6ae4014a707893055433818589`.
//! structHash = keccak256(abi.encode(ORDER_TYPEHASH, salt, maker, signer, tokenId,
//! makerAmount, takerAmount, side, signatureType, timestamp, metadata, builder)).
//! expiration, nonce, feeRateBps and taker are excluded. Changing expiration preserves the hash.
//! The domain uses `EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)`,
//! name `Polymarket CTF Exchange`, version `2`, and defaults to Polygon (137),
//! exchange `0xE111180000d2663C0091e4f400237545B87B996B` (use --chain-id 80002 for Amoy).
//! The digest is keccak256(0x19 || 0x01 || domainSeparator || structHash).
//! Use Ethereum Keccak256. The HTTP layer admits signature types 0 and 3; the
//! mock hashes order fields independently but does not validate signatures.

use crate::Result;

/// A 32-byte ABI word. Unsigned integer fields use big-endian byte order.
pub type Word = [u8; 32];

/// Solidity ORDER_TYPEHASH from ctf-exchange-v2 Structs.sol.
pub const ORDER_TYPE_HASH: Word = [
    0xbb, 0x86, 0x31, 0x8a, 0x21, 0x38, 0xf5, 0xfa, 0x8a, 0xe3, 0x2f, 0xbe, 0x8e, 0x65, 0x9f, 0x8f,
    0xcf, 0x13, 0xcc, 0x6a, 0xe4, 0x01, 0x4a, 0x70, 0x78, 0x93, 0x05, 0x54, 0x33, 0x81, 0x85, 0x89,
];

/// Deployment parameters for the exchange domain.
pub struct Domain {
    /// CTF signing domain version.
    pub version: u8,
    /// EIP-155 chain identifier.
    pub chain_id: u64,
    /// Address of the verifying exchange contract.
    pub exchange: [u8; 20],
}

impl Default for Domain {
    fn default() -> Self {
        Self {
            version: 2,
            chain_id: 137,
            exchange: [
                0xe1, 0x11, 0x18, 0x00, 0x00, 0xd2, 0x66, 0x3c, 0x00, 0x91, 0xe4, 0xf4, 0x00, 0x23,
                0x75, 0x45, 0xb8, 0x7b, 0x99, 0x6b,
            ],
        }
    }
}

/// Signed order fields in Solidity declaration order.
pub struct Order {
    /// Salt chosen by the order builder.
    pub salt: Word,
    /// Maker account.
    pub maker: [u8; 20],
    /// Signing account.
    pub signer: [u8; 20],
    /// Outcome token identifier.
    pub token_id: Word,
    /// Integer amount offered.
    pub maker_amount: Word,
    /// Integer amount requested.
    pub taker_amount: Word,
    /// Buy (0) or sell (1).
    pub side: u8,
    /// Signature scheme identifier.
    pub signature_type: u8,
    /// Builder timestamp in milliseconds.
    pub timestamp: Word,
    /// Signed metadata bytes.
    pub metadata: Word,
    /// Signed builder identifier.
    pub builder: Word,
}

/// Compute the order digest independently of the trader.
pub fn digest(domain: &Domain, order: &Order) -> Result<Word> {
    use sha3::{Digest, Keccak256};
    fn padded<const N: usize>(bytes: &[u8; N]) -> Word {
        let mut word = [0; 32];
        for (dest, src) in word.iter_mut().rev().zip(bytes.iter().rev()) {
            *dest = *src;
        }
        word
    }
    fn hash_words(words: &[Word]) -> Word {
        let mut hash = Keccak256::new();
        for word in words {
            hash.update(word);
        }
        hash.finalize().into()
    }
    let version = match domain.version {
        2 => b"2",
        3 => b"3",
        _ => return Err(crate::Error::BadRequest),
    };
    let separator = hash_words(&[
        Keccak256::digest(
            b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)",
        )
        .into(),
        Keccak256::digest(b"Polymarket CTF Exchange").into(),
        Keccak256::digest(version).into(),
        padded(&domain.chain_id.to_be_bytes()),
        padded(&domain.exchange),
    ]);
    let structure = hash_words(&[
        ORDER_TYPE_HASH,
        order.salt,
        padded(&order.maker),
        padded(&order.signer),
        order.token_id,
        order.maker_amount,
        order.taker_amount,
        padded(&[order.side]),
        padded(&[order.signature_type]),
        order.timestamp,
        order.metadata,
        order.builder,
    ]);
    Ok(Keccak256::new()
        .chain_update([0x19, 1])
        .chain_update(separator)
        .chain_update(structure)
        .finalize()
        .into())
}

impl Domain {
    pub fn set_exchange(&mut self, address: &str) -> Result<()> {
        self.exchange = crate::numbers::bytes(address)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        hash::digest,
        numbers::{bytes, hex, word},
        Domain, Order,
    };
    use crate::{
        json::{self, Value},
        Error::BadRequest,
        Result,
    };

    #[allow(clippy::panic_in_result_fn)]
    #[test]
    fn golden_hashes_and_unsigned_expiration() -> Result<()> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/evidence/m0/signing_hmac_vectors.json");
        let evidence = std::fs::read_to_string(path)?;
        let (_, tail) = evidence.split_once(r#""orders""#).ok_or(BadRequest)?;
        let array = tail.trim_start().strip_prefix(':').ok_or(BadRequest)?;
        let Value::Array(vectors) = json::parse_prefix(array)? else {
            return Err(BadRequest);
        };
        let mut hashes = std::collections::BTreeMap::new();
        for v in vectors {
            if v.field("version")?.number()? != "2" {
                continue;
            }
            let fields = v.field("fields")?;
            let n = |key| word(fields.field(key)?.number()?);
            let num = |key| {
                fields
                    .field(key)?
                    .number()?
                    .parse::<u8>()
                    .map_err(|_| BadRequest)
            };
            let typed_domain = v.field("typed_data")?.field("domain")?;
            let domain = Domain {
                version: 2,
                chain_id: typed_domain
                    .field("chainId")?
                    .number()?
                    .parse()
                    .map_err(|_| BadRequest)?,
                exchange: bytes(typed_domain.field("verifyingContract")?.string()?)?,
            };
            let order = Order {
                salt: n("salt")?,
                maker: bytes(fields.field("maker")?.string()?)?,
                signer: bytes(fields.field("signer")?.string()?)?,
                token_id: n("tokenId")?,
                maker_amount: n("makerAmount")?,
                taker_amount: n("takerAmount")?,
                side: num("side")?,
                signature_type: num("signatureType")?,
                timestamp: n("timestamp")?,
                metadata: bytes(fields.field("metadata")?.string()?)?,
                builder: bytes(fields.field("builder")?.string()?)?,
            };
            let name = v.field("name")?.string()?;
            let hash = hex(&digest(&domain, &order)?);
            assert_eq!(hash, v.field("digest")?.string()?, "{name}");
            hashes.insert(name.to_owned(), hash);
        }
        assert_eq!(hashes.len(), 8);
        let normal = hashes.get("v2_buy_normal").ok_or(BadRequest)?;
        assert_eq!(
            normal,
            "0xe581c528f2d1ea9d2706b099c400ca7dd836f049a273e78b3541103d3c57d909"
        );
        assert_eq!(Some(normal), hashes.get("v2_buy_normal_exp"));
        Ok(())
    }

    #[allow(clippy::panic_in_result_fn)]
    #[test]
    fn swapping_maker_and_signer_changes_digest() -> Result<()> {
        let domain = Domain {
            chain_id: 137,
            ..Domain::default()
        };
        let mut order = Order {
            salt: word("1")?,
            maker: [0x11; 20],
            signer: [0x22; 20],
            token_id: word("1")?,
            maker_amount: word("1")?,
            taker_amount: word("1")?,
            side: 0,
            signature_type: 0,
            timestamp: word("1")?,
            metadata: [0; 32],
            builder: [0; 32],
        };
        let original = digest(&domain, &order)?;
        assert_eq!(
            hex(&original),
            "0x5d0dbe9544ad9f6d5fbf72c0cd07b63c567afc6eba2b03be9fbc28fb50ec187d"
        );
        assert_ne!(
            original,
            digest(
                &Domain {
                    chain_id: 80002,
                    ..domain
                },
                &order
            )?
        );
        std::mem::swap(&mut order.maker, &mut order.signer);
        assert_ne!(original, digest(&domain, &order)?);
        Ok(())
    }
}
