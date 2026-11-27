//! Independent EIP-712 V2 encoding (live since 2026-04-28).
//! The signed type is
//! `Order(uint256 salt,address maker,address signer,uint256 tokenId,uint256 makerAmount,uint256 takerAmount,uint8 side,uint8 signatureType,uint256 timestamp,bytes32 metadata,bytes32 builder)`.
//! Its Solidity type hash is `0xbb86318a2138f5fa8ae32fbe8e659f8fcf13cc6ae4014a707893055433818589`.
//! structHash = keccak256(abi.encode(ORDER_TYPEHASH, salt, maker, signer, tokenId,
//! makerAmount, takerAmount, side, signatureType, timestamp, metadata, builder)).
//! expiration, nonce, feeRateBps and taker are excluded. Changing expiration preserves the hash.
//! The domain uses `EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)`,
//! name `Polymarket CTF Exchange`, version `2`, and defaults to Amoy (80002),
//! exchange `0xE111180000d2663C0091e4f400237545B87B996B` (also deployed on Polygon 137).
//! The digest is keccak256(0x19 || 0x01 || domainSeparator || structHash).
//! Use Ethereum Keccak256. Only the HTTP layer restricts signatureType to EOA.

use crate::Result;

/// A 32-byte ABI word. Unsigned integer fields use big-endian byte order.
pub type Word = [u8; 32];

/// Solidity ORDER_TYPEHASH from ctf-exchange-v2 Structs.sol.
pub const ORDER_TYPE_HASH: Word = [
    0xbb, 0x86, 0x31, 0x8a, 0x21, 0x38, 0xf5, 0xfa, 0x8a, 0xe3, 0x2f, 0xbe, 0x8e, 0x65, 0x9f, 0x8f,
    0xcf, 0x13, 0xcc, 0x6a, 0xe4, 0x01, 0x4a, 0x70, 0x78, 0x93, 0x05, 0x54, 0x33, 0x81, 0x85, 0x89,
];

/// Deployment parameters for the V2 exchange domain.
pub struct Domain {
    /// EIP-155 chain identifier.
    pub chain_id: u64,
    /// Address of the verifying exchange contract.
    pub exchange: [u8; 20],
}

impl Default for Domain {
    fn default() -> Self {
        Self {
            chain_id: 80002,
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

/// Compute the V2 order digest independently of the trader.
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
    let separator = hash_words(&[
        Keccak256::digest(
            b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)",
        )
        .into(),
        Keccak256::digest(b"Polymarket CTF Exchange").into(),
        Keccak256::digest(b"2").into(),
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
        state::{Status, StoredOrder},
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
        let fixture = include_bytes!("../../../fixtures/pm-mock-exchange/eip712_v2_golden.json");
        let root = json::parse(fixture)?;
        let common = root.field("common")?;
        let n = |k| word(common.field(k)?.number()?);
        let Value::Array(vectors) = root.field("vectors")? else {
            return Err(BadRequest);
        };
        assert_eq!(vectors.len(), 3);
        for v in vectors {
            let num = |key| {
                v.field(key)?
                    .number()?
                    .parse::<u8>()
                    .map_err(|_| BadRequest)
            };
            let mut domain = Domain {
                chain_id: v
                    .field("chainId")?
                    .number()?
                    .parse()
                    .map_err(|_| BadRequest)?,
                ..Domain::default()
            };
            domain.set_exchange(root.field("verifyingContract")?.string()?)?;
            let order = Order {
                salt: n("salt")?,
                maker: bytes(v.field("maker")?.string()?)?,
                signer: bytes(v.field("signer")?.string()?)?,
                token_id: n("tokenId")?,
                maker_amount: n("makerAmount")?,
                taker_amount: n("takerAmount")?,
                side: common
                    .field("side")?
                    .number()?
                    .parse()
                    .map_err(|_| BadRequest)?,
                signature_type: num("signatureType")?,
                timestamp: n("timestamp")?,
                metadata: bytes(common.field("metadata")?.string()?)?,
                builder: bytes(common.field("builder")?.string()?)?,
            };
            let mut stored = StoredOrder {
                order,
                owner: String::new(),
                expiration: "0".into(),
                status: Status::Live,
                size_matched: [0; 32],
            };
            let hash = digest(&domain, &stored.order)?;
            assert_eq!(hex(&hash), v.field("hash")?.string()?);
            stored.expiration = "12345".into();
            assert_eq!(digest(&domain, &stored.order)?, hash);
        }
        Ok(())
    }
}
