//! CTF V2/ExchangeV3 settlement amounts from two finalized receipt readings.
//! RPC providers are trusted witnesses, not a cryptographic inclusion proof.
//! See docs/ENGINE_SLICE.md, "Receipt acquisition and accounting".
use crate::{require, Error, Result};
use pm_ledger::Execution;
use pm_types::{InstrumentId, Micros, Qty, Side};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeSet;

// Keccak-256 of the ABI signature; independently generated with PyCryptodome.
pub const ORDER_FILLED_TOPIC: &str =
    "0xd543adfd945773f1a62f74f0ee55a5e3b9b1a28262980ba90b1a89f2ea84d8ee";
pub const CTF_EXCHANGE: &str = "0xe111180000d2663c0091e4f400237545b87b996b";
pub const NEG_RISK_EXCHANGE: &str = "0xe2222d279d744050d28e00520010520000310f59";
pub(crate) const BINARY_MODULE: &str = "0x1000008dd9001b968442c1000017eae6e0da00ba";
pub(crate) const CONDITION_RESOLVED: &str =
    "0xe560c1a2847d4cf2e66de11fe592605556989449f38cc3ab96e2e287daa68caa";
pub(crate) const RECEIPT_LIMIT: usize = 131_072;
pub(crate) const BLOCK_LIMIT: usize = 65_536;

pub struct ExpectedReceipt {
    pub order_hash: [u8; 32],
    pub wallet: [u8; 20],
    pub exchange: [u8; 20],
    pub instrument: InstrumentId,
    pub side: Side,
    pub builder: [u8; 32],
    pub metadata: [u8; 32],
}

/// Original UTF-8 JSON-RPC bodies. Request IDs and methods are fixed by the
/// reader: 1 chainId, 2 receipt, 3 finalized block, 4 canonical receipt block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptReading {
    pub provider: [u8; 32],
    pub chain: String,
    pub receipt: String,
    pub finalized: String,
    pub canonical: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptEvidence {
    pub transaction: [u8; 32],
    pub readings: [ReceiptReading; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedReceipt {
    pub transaction: [u8; 32],
    pub block_hash: [u8; 32],
    pub block_number: u64,
    pub collateral_micros: i64,
    pub quantity_micros: i64,
    pub cash_fee_micros: i64,
    pub log_indices: Vec<u64>,
    allocations: Vec<Allocation>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Allocation {
    index: u64,
    collateral: i64,
    shares: i64,
    fee: i64,
    counterparty: [u8; 20],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response<T> {
    jsonrpc: String,
    id: u64,
    result: T,
}
pub(crate) fn response<T: DeserializeOwned>(body: &str, id: u64, bound: usize) -> Result<T> {
    require(body.len() <= bound, "RPC body bound")?;
    let result: Response<T> = serde_json::from_str(body).map_err(Error::Json)?;
    require(result.jsonrpc == "2.0" && result.id == id, "RPC envelope")?;
    Ok(result.result)
}
pub(crate) fn bytes<const N: usize>(text: &str) -> Result<[u8; N]> {
    hex::decode(text.strip_prefix("0x").ok_or(Error::Field("hex prefix"))?)
        .map_err(|_| Error::Field("hex bytes"))?
        .try_into()
        .map_err(|_| Error::Field("hex width"))
}
pub(crate) fn quantity(text: &str) -> Result<u64> {
    let digits = text
        .strip_prefix("0x")
        .ok_or(Error::Field("RPC quantity"))?;
    require(
        !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_hexdigit())
            && (digits.len() == 1 || !digits.starts_with('0')),
        "RPC quantity",
    )?;
    u64::from_str_radix(digits, 16).map_err(|_| Error::Field("RPC quantity"))
}
#[derive(Deserialize)]
pub(crate) struct Block {
    pub number: String,
    pub hash: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub transaction_hash: String,
    pub block_hash: String,
    pub block_number: String,
    status: String,
    pub(crate) logs: Vec<Log>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Log {
    pub(crate) address: String,
    pub(crate) topics: Vec<String>,
    pub(crate) data: String,
    block_hash: String,
    block_number: String,
    transaction_hash: String,
    pub(crate) log_index: String,
    removed: bool,
}
pub(crate) fn word(data: &[u8], index: usize) -> Result<[u8; 32]> {
    let start = index.checked_mul(32).ok_or(Error::Field("ABI index"))?;
    let end = start.checked_add(32).ok_or(Error::Field("ABI index"))?;
    data.get(start..end)
        .ok_or(Error::Field("ABI word"))?
        .try_into()
        .map_err(|_| Error::Field("ABI word"))
}
pub(crate) fn integer(word: [u8; 32]) -> Result<i64> {
    require(
        word.get(..24)
            .is_some_and(|high| high.iter().all(|b| *b == 0)),
        "ABI amount overflow",
    )?;
    let low = word
        .get(24..)
        .ok_or(Error::Field("ABI amount"))?
        .try_into()
        .map_err(|_| Error::Field("ABI amount"))?;
    i64::try_from(u64::from_be_bytes(low)).map_err(|_| Error::Field("ABI amount overflow"))
}
pub(crate) fn address(topic: &str) -> Result<[u8; 20]> {
    let value = bytes::<32>(topic)?;
    require(
        value
            .get(..12)
            .is_some_and(|high| high.iter().all(|b| *b == 0)),
        "ABI address padding",
    )?;
    value
        .get(12..)
        .ok_or(Error::Field("ABI address"))?
        .try_into()
        .map_err(|_| Error::Field("ABI address"))
}
fn terms(log: &Log, expected: &ExpectedReceipt) -> Result<(i64, i64, i64, [u8; 20])> {
    require(log.topics.len() == 4, "OrderFilled topic count")?;
    require(
        address(log.topics.get(2).ok_or(Error::Field("maker topic"))?)? == expected.wallet,
        "receipt maker",
    )?;
    let counterparty = address(log.topics.get(3).ok_or(Error::Field("taker topic"))?)?;
    let data = hex::decode(
        log.data
            .strip_prefix("0x")
            .ok_or(Error::Field("ABI data"))?,
    )
    .map_err(|_| Error::Field("ABI data"))?;
    require(data.len() == 224, "OrderFilled data width")?;
    let side = match integer(word(&data, 0)?)? {
        0 => Side::Buy,
        1 => Side::Sell,
        _ => return Err(Error::Field("ABI side")),
    };
    require(
        side == expected.side && word(&data, 1)? == expected.instrument.bytes(),
        "receipt instrument/side",
    )?;
    require(
        word(&data, 5)? == expected.builder && word(&data, 6)? == expected.metadata,
        "receipt metadata",
    )?;
    let (making, taking, fee) = (
        integer(word(&data, 2)?)?,
        integer(word(&data, 3)?)?,
        integer(word(&data, 4)?)?,
    );
    let (cash, shares) = if side == Side::Buy {
        (making, taking)
    } else {
        (taking, making)
    };
    Execution::new(
        side,
        Micros::new(cash),
        Qty::new(shares).map_err(|_| Error::Field("receipt shares"))?,
        Micros::new(fee),
        Micros::new(0),
    )
    .map_err(|_| Error::Field("receipt amounts"))?;
    Ok((cash, shares, fee, counterparty))
}

pub(crate) fn checked_receipt(
    reading: &ReceiptReading,
    tx: [u8; 32],
) -> Result<(Receipt, u64, [u8; 32])> {
    let chain: String = response(&reading.chain, 1, 4096)?;
    require(quantity(&chain)? == 137, "chain id")?;
    let receipt: Receipt = response(&reading.receipt, 2, RECEIPT_LIMIT)?;
    let finalized: Block = response(&reading.finalized, 3, BLOCK_LIMIT)?;
    let canonical: Block = response(&reading.canonical, 4, BLOCK_LIMIT)?;
    let block = quantity(&receipt.block_number)?;
    let block_hash = bytes::<32>(&receipt.block_hash)?;
    require(
        block > 0
            && block_hash != [0; 32]
            && bytes::<32>(&receipt.transaction_hash)? == tx
            && quantity(&receipt.status)? == 1,
        "successful receipt identity",
    )?;
    require(
        quantity(&canonical.number)? == block && bytes::<32>(&canonical.hash)? == block_hash,
        "canonical receipt block",
    )?;
    let floor = quantity(&finalized.number)?;
    let floor_hash = bytes::<32>(&finalized.hash)?;
    require(
        floor >= block && floor_hash != [0; 32] && (floor != block || floor_hash == block_hash),
        "receipt finality",
    )?;
    require(receipt.logs.len() <= 1024, "receipt log bound")?;
    let mut indices = BTreeSet::new();
    for log in &receipt.logs {
        require(
            indices.insert(quantity(&log.log_index)?),
            "duplicate receipt log index",
        )?;
        require(
            !log.removed
                && bytes::<32>(&log.transaction_hash)? == tx
                && bytes::<32>(&log.block_hash)? == block_hash
                && quantity(&log.block_number)? == block,
            "receipt log identity",
        )?;
    }
    Ok((receipt, block, block_hash))
}
fn normalize(
    reading: &ReceiptReading,
    tx: [u8; 32],
    expected: &ExpectedReceipt,
) -> Result<ConfirmedReceipt> {
    let (receipt, block, block_hash) = checked_receipt(reading, tx)?;
    let mut result = ConfirmedReceipt {
        transaction: tx,
        block_hash,
        block_number: block,
        collateral_micros: 0,
        quantity_micros: 0,
        cash_fee_micros: 0,
        log_indices: Vec::new(),
        allocations: Vec::new(),
    };
    for log in receipt.logs {
        let index = quantity(&log.log_index)?;
        if bytes::<20>(&log.address)? != expected.exchange
            || log.topics.first().map(String::as_str) != Some(ORDER_FILLED_TOPIC)
        {
            continue;
        }
        if bytes::<32>(log.topics.get(1).ok_or(Error::Field("order topic"))?)?
            != expected.order_hash
        {
            continue;
        }
        let (cash, shares, fee, counterparty) = terms(&log, expected)?;
        result.collateral_micros = result
            .collateral_micros
            .checked_add(cash)
            .ok_or(Error::Field("receipt sum overflow"))?;
        result.quantity_micros = result
            .quantity_micros
            .checked_add(shares)
            .ok_or(Error::Field("receipt sum overflow"))?;
        result.cash_fee_micros = result
            .cash_fee_micros
            .checked_add(fee)
            .ok_or(Error::Field("receipt sum overflow"))?;
        result.log_indices.push(index);
        result.allocations.push(Allocation {
            index,
            collateral: cash,
            shares,
            fee,
            counterparty,
        });
    }
    require(!result.log_indices.is_empty(), "receipt lacks this order")?;
    result.log_indices.sort_unstable();
    result.allocations.sort_by_key(|row| row.index);
    Execution::new(
        expected.side,
        Micros::new(result.collateral_micros),
        Qty::new(result.quantity_micros).map_err(|_| Error::Field("receipt shares"))?,
        Micros::new(result.cash_fee_micros),
        Micros::new(0),
    )
    .map_err(|_| Error::Field("receipt total amounts"))?;
    Ok(result)
}

pub fn verify_receipt(
    evidence: &ReceiptEvidence,
    expected: &ExpectedReceipt,
) -> Result<ConfirmedReceipt> {
    require(evidence.transaction != [0; 32], "zero transaction")?;
    require(
        expected.order_hash != [0; 32] && expected.wallet != [0; 20],
        "receipt order identity",
    )?;
    // ExchangeV3 retains this exact OrderFilled ABI; see docs/EXCHANGE_V3.md.
    crate::PositionLedger::for_exchange(expected.exchange)?;
    let [a, b] = &evidence.readings;
    require(
        a.provider != b.provider && a.provider != [0; 32] && b.provider != [0; 32],
        "distinct RPC providers",
    )?;
    let first = normalize(a, evidence.transaction, expected)?;
    let second = normalize(b, evidence.transaction, expected)?;
    require(first == second, "RPC receipt disagreement")?;
    Ok(first)
}

pub fn verify_binary_resolution(
    evidence: &ReceiptEvidence,
    providers: [[u8; 32]; 2],
    condition: [u8; 32],
    height: u64,
) -> Result<(u64, u64, [i64; 2])> {
    #[derive(Deserialize)]
    struct Timestamp {
        timestamp: String,
    }
    let [a, b] = &evidence.readings;
    require(
        [a.provider, b.provider] == providers
            && a.provider != b.provider
            && a.provider != [0; 32]
            && b.provider != [0; 32]
            && condition != [0; 32]
            && evidence.transaction != [0; 32],
        "resolution receipt identity",
    )?;
    let read = |reading: &ReceiptReading| {
        let (receipt, block, hash) = checked_receipt(reading, evidence.transaction)?;
        require(block == height, "resolution receipt block")?;
        let timestamp =
            quantity(&response::<Timestamp>(&reading.canonical, 4, BLOCK_LIMIT)?.timestamp)?;
        let mut matches = receipt.logs.iter().filter(|log| {
            log.address.eq_ignore_ascii_case(BINARY_MODULE)
                && log.topics.first().is_some_and(|s| s == CONDITION_RESOLVED)
                && log.topics.get(1).and_then(|value| bytes::<32>(value).ok()) == Some(condition)
        });
        let log = matches
            .next()
            .ok_or(Error::Field("resolution event missing"))?;
        require(
            matches.next().is_none() && log.topics.len() == 2,
            "resolution event count",
        )?;
        let data = bytes::<128>(&log.data)?;
        require(
            integer(word(&data, 0)?)? == 32 && integer(word(&data, 1)?)? == 2,
            "resolution payout layout",
        )?;
        let payouts = [integer(word(&data, 2)?)?, integer(word(&data, 3)?)?];
        require(
            payouts[0].checked_add(payouts[1]) == Some(1_000_000),
            "resolution payout sum",
        )?;
        Ok((hash, quantity(&log.log_index)?, timestamp, payouts))
    };
    let first = read(a)?;
    require(first == read(b)?, "resolution RPC disagreement")?;
    Ok((first.1, first.2, first.3))
}
