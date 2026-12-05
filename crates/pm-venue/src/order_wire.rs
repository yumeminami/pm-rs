//! Parse before I/O and project before persistence. Never format untrusted errors.
use crate::{require, ApiCredentials, Error, ExpectedSignedOrder, Operation, Result};
use pm_journal::PreparedReceipt;
use pm_types::{InstrumentId, OrderType, Price, Qty};
use serde::{Deserialize, Serialize};
#[cfg(test)]
#[path = "order_wire_tests.rs"]
mod v3_tests;
pub(crate) fn word(value: &str) -> Result<[u8; 32]> {
    require(
        value.len() <= 78 && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()),
        "uint256",
    )?;
    if value == "0" {
        return Ok([0; 32]);
    }
    require(!value.starts_with('0'), "canonical uint256")?;
    InstrumentId::from_decimal_str(value)
        .map(|v| v.bytes())
        .map_err(|_| Error::Field("uint256"))
}
fn fixed<const N: usize>(value: &str) -> Result<[u8; N]> {
    crate::receipts::bytes(value)
}
pub(crate) fn hash(value: &str) -> Result<String> {
    Ok(format!("0x{}", hex::encode(fixed::<32>(value)?)))
}
fn order_type(value: &str) -> Result<OrderType> {
    match value {
        "GTD" => Ok(OrderType::Gtd),
        "GTC" => Ok(OrderType::Gtc),
        "FOK" => Ok(OrderType::Fok),
        "FAK" => Ok(OrderType::Fak),
        _ => Err(Error::Field("order type")),
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    order: Signed,
    owner: String,
    order_type: String,
    post_only: bool,
    defer_exec: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Signed {
    salt: u64,
    maker: String,
    signer: String,
    token_id: String,
    maker_amount: String,
    taker_amount: String,
    side: String,
    signature_type: u8,
    timestamp: String,
    metadata: String,
    builder: String,
    expiration: String,
    signature: String,
}
pub(crate) fn verify(
    bytes: &[u8],
    receipt: &PreparedReceipt,
    expected: &ExpectedSignedOrder,
    credentials: &ApiCredentials,
) -> Result<()> {
    let e: Envelope =
        serde_json::from_slice(bytes).map_err(|_| Error::Field("outbound order schema"))?;
    require(
        e.post_only == expected.post_only
            && e.post_only == receipt.post_only()
            && !e.defer_exec
            && e.owner == credentials.owner()
            && order_type(&e.order_type)? == receipt.order_type(),
        "outbound routing",
    )?;
    pm_oms::check_order_options(receipt.order_type(), e.post_only)
        .map_err(|_| Error::Field("outbound post-only requires GTC or GTD"))?;
    let s = e.order;
    let o = pm_sign::Order {
        salt: pm_sign::word(&s.salt.to_be_bytes()).map_err(|_| Error::Field("salt"))?,
        maker: fixed(&s.maker)?,
        signer: fixed(&s.signer)?,
        token_id: word(&s.token_id)?,
        maker_amount: word(&s.maker_amount)?,
        taker_amount: word(&s.taker_amount)?,
        side: match s.side.as_str() {
            "BUY" => 0,
            "SELL" => 1,
            _ => return Err(Error::Field("order side")),
        },
        signature_type: s.signature_type,
        timestamp: word(&s.timestamp)?,
        metadata: fixed(&s.metadata)?,
        builder: fixed(&s.builder)?,
    };
    require(
        o == expected.order
            && expected.authorizer == credentials.address()
            && s.expiration == receipt.expiration().seconds().to_string(),
        "outbound economics/identity",
    )?;
    let positions = crate::PositionLedger::for_exchange(expected.domain.exchange)?;
    require(
        expected.domain.chain_id == 137 && expected.domain.version == positions.domain_version(),
        "outbound exchange domain",
    )?;
    positions.check_amount(
        if o.side == 0 {
            pm_types::Side::Buy
        } else {
            pm_types::Side::Sell
        },
        receipt.order_type(),
        expected.buy_budget.is_some(),
    )?;
    if let Some(b) = expected.buy_budget {
        require(
            o.maker_amount == word(&b.cash().micros().to_string())?
                && o.taker_amount == word(&b.minimum_shares().micros().to_string())?,
            "outbound budget amounts",
        )?;
    }
    let hash =
        pm_sign::order_digest(&expected.domain, &o).map_err(|_| Error::Field("order digest"))?;
    let signature = hex::decode(
        s.signature
            .strip_prefix("0x")
            .ok_or(Error::Field("signature encoding"))?,
    )
    .map_err(|_| Error::Field("signature encoding"))?;
    require(
        hash == *receipt.order_hash() && pm_codec::sha256(&signature) == *receipt.sig_sha256(),
        "outbound signature hash",
    )?;
    expected
        .wallet_signer
        .verify(&expected.domain, &o, &signature, &expected.authorizer)
}
#[derive(Deserialize, Serialize)]
struct Post {
    success: bool,
    #[serde(rename = "orderID")]
    order_id: Option<String>,
    status: String,
}
pub(crate) fn batch_hash(bytes: &[u8]) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Identity {
        #[serde(rename = "orderID")]
        order_id: Option<String>,
    }
    let result: Identity =
        serde_json::from_slice(bytes).map_err(|_| Error::Field("POST batch identity"))?;
    result
        .order_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(hash)
        .transpose()
}
#[derive(Deserialize, Serialize)]
struct Open {
    id: String,
    status: String,
    asset_id: String,
    side: String,
    price: String,
    original_size: String,
    size_matched: String,
    expiration: String,
    owner: String,
    maker_address: String,
    order_type: String,
}

pub(crate) fn project_cancel(bytes: &[u8], target: [u8; 32]) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    struct Cancel {
        canceled: Vec<String>,
        not_canceled: std::collections::BTreeMap<String, String>,
    }
    let Ok(cancel) = serde_json::from_slice::<Cancel>(bytes) else {
        return Ok(b"{}".to_vec());
    };
    let target = format!("0x{}", hex::encode(target));
    let result = match (cancel.canceled.as_slice(), cancel.not_canceled.len()) {
        ([id], 0) if hash(id)? == target => "acknowledged",
        ([], 1) => {
            let Some((id, reason)) = cancel.not_canceled.first_key_value() else {
                return Err(Error::Field("DELETE result count"));
            };
            require(hash(id)? == target, "DELETE result target")?;
            if reason.eq_ignore_ascii_case("Order not found or already canceled") {
                "not_found_or_already_canceled"
            } else {
                "not_canceled"
            }
        }
        ([], 0) => "unconfirmed",
        _ => return Err(Error::Field("DELETE result target")),
    };
    // An acknowledgement records the result of the request. Only a qualified
    // order read supplies a cumulative fill quantity and can release risk.
    serde_json::to_vec(&serde_json::json!({"cancel_result":result}))
        .map_err(|_| Error::Field("DELETE projection"))
}

pub(crate) fn project(operation: Operation, bytes: &[u8]) -> Result<Vec<u8>> {
    require(
        operation != Operation::Delete,
        "DELETE projection requires target",
    )?;
    if operation == Operation::Post {
        let mut p: Post = serde_json::from_slice(bytes).map_err(|_| Error::Field("POST schema"))?;
        p.order_id = p.order_id.as_deref().map(hash).transpose()?;
        p.status = p.status.to_ascii_uppercase();
        require(
            matches!(
                p.status.as_str(),
                "LIVE" | "DELAYED" | "PENDING" | "MATCHED"
            ),
            "POST status",
        )?;
        return serde_json::to_vec(&p).map_err(|_| Error::Field("POST projection"));
    }
    let Some(mut p) =
        serde_json::from_slice::<Option<Open>>(bytes).map_err(|_| Error::Field("GET schema"))?
    else {
        return Ok(b"null".to_vec());
    };
    p.id = hash(&p.id)?;
    // The CLOB cancels the unfilled remainder at resolution. Persist the
    // established cancellation status so old journal observations still replay.
    if p.status == "CANCELED_MARKET_RESOLVED" {
        p.status = "CANCELED".into();
    }
    require(
        matches!(p.status.as_str(), "LIVE" | "MATCHED" | "CANCELED")
            && matches!(p.side.as_str(), "BUY" | "SELL"),
        "GET status/side",
    )?;
    word(&p.asset_id)?;
    Price::from_decimal_str(&p.price).map_err(|_| Error::Field("GET price"))?;
    Qty::from_decimal_str(&p.original_size).map_err(|_| Error::Field("GET size"))?;
    if p.size_matched != "0" && p.size_matched != "0.0" && p.size_matched != "0.000000" {
        Qty::from_decimal_str(&p.size_matched).map_err(|_| Error::Field("GET matched"))?;
    }
    require(
        p.expiration.len() <= 20
            && p.expiration.bytes().all(|b| b.is_ascii_digit())
            && p.expiration.parse::<u64>().is_ok(),
        "GET expiration",
    )?;
    require(crate::trades::ascii_id(&p.owner), "GET owner")?;
    p.owner = hex::encode(pm_codec::sha256(p.owner.as_bytes()));
    p.maker_address = format!("0x{}", hex::encode(fixed::<20>(&p.maker_address)?));
    order_type(&p.order_type)?;
    serde_json::to_vec(&p).map_err(|_| Error::Field("GET projection"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn exact_cancel_acknowledgement_redacts_errors_and_checks_hash() {
        let target = [1; 32];
        let id = format!("0x{}", hex::encode(target));
        let project =
            |body: serde_json::Value| project_cancel(&serde_json::to_vec(&body).unwrap(), target);
        assert_eq!(
            project(json!({"canceled":[id],"not_canceled":{}})).unwrap(),
            br#"{"cancel_result":"acknowledged"}"#
        );
        assert_eq!(
            project(json!({"canceled":[],"not_canceled":{id.clone():"Order not found or already canceled"}})).unwrap(),
            br#"{"cancel_result":"not_found_or_already_canceled"}"#
        );
        assert_eq!(
            project(json!({"canceled":[],"not_canceled":{id.clone():"secret-canary"}})).unwrap(),
            br#"{"cancel_result":"not_canceled"}"#
        );
        assert!(project(json!({"canceled":[id],"not_canceled":{id:"contradiction"}})).is_err());
        assert!(project(json!({"canceled":["0x1234"],"not_canceled":{}})).is_err());
    }
    #[test]
    fn resolution_cancellation_preserves_order_identity_and_partial_match() {
        let open = json!({"id":format!("0x{}","01".repeat(32)),"status":"CANCELED_MARKET_RESOLVED",
            "asset_id":"1234","side":"BUY","price":"0.13","original_size":"8.82",
            "size_matched":"8.812407","expiration":"0","owner":"secret-owner-canary",
            "maker_address":format!("0x{}","02".repeat(20)),"order_type":"GTC"});
        let projected = project(Operation::Get, &serde_json::to_vec(&open).unwrap()).unwrap();
        let projected: serde_json::Value = serde_json::from_slice(&projected).unwrap();
        assert_eq!(projected["status"], "CANCELED");
        for key in [
            "id",
            "asset_id",
            "side",
            "price",
            "original_size",
            "size_matched",
            "expiration",
            "maker_address",
            "order_type",
        ] {
            assert_eq!(projected[key], open[key], "{key}");
        }
        assert_ne!(projected["owner"], open["owner"]);
        assert_eq!(project(Operation::Get, b"null").unwrap(), b"null");
    }

    #[test]
    fn projection_validates_known_fields_discards_unknowns_and_hashes_owner() {
        let base = json!({"id":format!("0x{}","01".repeat(32)),"status":"LIVE","asset_id":"1234","side":"BUY","price":"0.44","original_size":"5","size_matched":"0","expiration":"2000000000","owner":"secret-owner-canary","maker_address":format!("0x{}","02".repeat(20)),"order_type":"GTD","unknown":"secret-error-canary"});
        let bytes = project(Operation::Get, &serde_json::to_vec(&base).unwrap()).unwrap();
        let output = String::from_utf8(bytes).unwrap();
        assert!(!output.contains("secret-owner-canary"));
        assert!(!output.contains("secret-error-canary"));
        assert!(output.contains(&hex::encode(pm_codec::sha256(b"secret-owner-canary"))));
        for field in [
            "id",
            "status",
            "asset_id",
            "side",
            "price",
            "original_size",
            "size_matched",
            "expiration",
            "maker_address",
            "order_type",
        ] {
            let mut changed = base.clone();
            changed[field] = json!("secret-field-canary");
            assert!(
                project(Operation::Get, &serde_json::to_vec(&changed).unwrap()).is_err(),
                "{field}"
            );
        }
        for bytes in [
            b"{\"status\":\"LIVE\",\"status\":\"CANCELED\"}".as_slice(),
            b"secret-body-canary",
            b"[]",
        ] {
            assert!(project(Operation::Get, bytes).is_err());
        }
        assert_eq!(project(Operation::Get, b"null").unwrap(), b"null");
        let post = json!({"success":true,"orderID":base["id"],"status":"live","errorMsg":"secret-error-canary"});
        let bytes = project(Operation::Post, &serde_json::to_vec(&post).unwrap()).unwrap();
        assert!(!String::from_utf8(bytes)
            .unwrap()
            .contains("secret-error-canary"));
    }
}
