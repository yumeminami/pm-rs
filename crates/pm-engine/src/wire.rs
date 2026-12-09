//! The loopback envelope and observations bind instrument, account and economics.
//! Parsing failures retain reservations. Only legacy format 1 uses limit-price
//! accounting. Format 2 records progress here and money from execution evidence.
use crate::{
    model::{Input, Observation, Order},
    network::Reply,
    require, Error, Result,
};
use pm_oms::OrderEvent;
use pm_types::{InstrumentId, Price, Qty, Side, TypesError};
use serde::Deserialize;

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;

pub const OWNER: &str = "pm-rs-loopback";

#[cfg(test)]
pub fn signer() -> Result<pm_sign::EoaSigner> {
    Ok(pm_sign::EoaSigner::new(&[1; 32])?)
}
pub(crate) fn order(input: &Input, identity: &crate::identity::Identity) -> Result<pm_sign::Order> {
    let intent = input.intent()?;
    identity.positions()?.check_intent(intent)?;
    let (maker, taker) = pm_oms::intent_amounts(intent)?;
    Ok(pm_sign::Order {
        salt: pm_sign::word(&input.salt.to_be_bytes())?,
        maker: identity.maker,
        signer: identity.order_signer(),
        token_id: intent.instrument().bytes(),
        maker_amount: pm_sign::word(&maker.micros().to_be_bytes())?,
        taker_amount: pm_sign::word(&taker.micros().to_be_bytes())?,
        side: u8::from(intent.side() == Side::Sell),
        signature_type: identity.signature_type,
        timestamp: pm_sign::word(&input.timestamp_ms.to_be_bytes())?,
        metadata: identity.metadata,
        builder: identity.builder,
    })
}
fn envelope(
    input: &Input,
    identity: &crate::identity::Identity,
    signature: &[u8],
    owner: &str,
    numeric_salt: bool,
) -> Result<Vec<u8>> {
    let intent = input.intent()?;
    let (maker, taker) = pm_oms::intent_amounts(intent)?;
    // Official V2 serializers require a JSON number here. Keep the old mock
    // representation byte-for-byte for replay of formats 1–3.
    let salt = if numeric_salt {
        serde_json::json!(input.salt)
    } else {
        serde_json::json!(input.salt.to_string())
    };
    let body = serde_json::json!({"order":{
        "salt":salt,"maker":format!("0x{}",hex::encode(identity.maker)),
        "signer":format!("0x{}",hex::encode(identity.order_signer())),"tokenId":input.token,
        "makerAmount":maker.micros().to_string(),"takerAmount":taker.micros().to_string(),
        "side":input.side,"signatureType":identity.signature_type,"timestamp":input.timestamp_ms.to_string(),
        "metadata":format!("0x{}",hex::encode(identity.metadata)),"builder":format!("0x{}",hex::encode(identity.builder)),
        "expiration":input.expiration.to_string(),"signature":format!("0x{}",hex::encode(signature))},
        "owner":owner,"orderType":input.order_type,"postOnly":input.post_only,"deferExec":false});
    Ok(serde_json::to_vec(&body)?)
}
pub fn build_for(
    input: &Input,
    identity: &crate::identity::Identity,
    signer: &pm_sign::EoaSigner,
) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    identity.validate()?;
    build_envelope(input, identity, signer, OWNER, false)
}
pub fn build_for_owner(
    input: &Input,
    identity: &crate::identity::Identity,
    signer: &pm_sign::EoaSigner,
    owner: &str,
) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    identity.validate()?;
    build_envelope(input, identity, signer, owner, true)
}
pub(crate) fn build_for_nex(
    input: &Input,
    identity: &crate::identity::Identity,
    signer: &pm_sign::EoaSigner,
    owner: &str,
) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    identity.validate_for_chain(pm_venue::NEX_AMOY_CHAIN_ID)?;
    let intent = input.intent()?;
    require(
        identity.positions()? == pm_venue::PositionLedger::PositionManager
            && identity.signature_type == 0
            && intent.order_type() == pm_types::OrderType::Gtd
            && intent.side() == Side::Buy
            && input.post_only,
        "Nex preparation requires an Amoy V3 EOA post-only GTD buy",
    )?;
    build_envelope(input, identity, signer, owner, true)
}
fn build_envelope(
    input: &Input,
    identity: &crate::identity::Identity,
    signer: &pm_sign::EoaSigner,
    owner: &str,
    numeric_salt: bool,
) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    require(
        signer.address()? == identity.signer,
        "signer identity mismatch",
    )?;
    let order = order(input, identity)?;
    let domain = identity.domain();
    let hash = pm_sign::order_digest(&domain, &order)?;
    let signature = identity.wallet_signer.sign(&domain, &order, signer)?;
    Ok((
        envelope(input, identity, &signature, owner, numeric_salt)?,
        hash,
        pm_codec::sha256(&signature),
    ))
}
#[cfg(test)]
pub fn build(input: &Input) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    build_for(input, &crate::identity::Identity::legacy()?, &signer()?)
}
/// Verify every stored envelope byte using public identity, without loading a key.
pub fn verify(
    input: &Input,
    identity: &crate::identity::Identity,
    prepared: &pm_journal::Prepared,
) -> Result<()> {
    #[derive(Deserialize)]
    struct Envelope {
        order: Signature,
    }
    #[derive(Deserialize)]
    struct Signature {
        signature: String,
    }
    let value: Envelope = serde_json::from_slice(prepared.signed_order())?;
    let signature = hex::decode(
        value
            .order
            .signature
            .strip_prefix("0x")
            .ok_or(Error::Invalid("signature encoding"))?,
    )
    .map_err(|_| Error::Invalid("signature encoding"))?;
    let order = order(input, identity)?;
    let domain = identity.domain();
    let hash = pm_sign::order_digest(&domain, &order)?;
    identity
        .wallet_signer
        .verify(&domain, &order, &signature, &identity.signer)?;
    require(
        prepared.signed_order() == envelope(input, identity, &signature, OWNER, false)?
            && prepared.order_hash() == &hash
            && prepared.sig_sha256() == &pm_codec::sha256(&signature)
            && prepared.expiration().seconds() == input.expiration
            && prepared.order_type() == input.intent()?.order_type(),
        "Prepared does not match intent",
    )
}

#[derive(Deserialize)]
struct Post {
    success: bool,
    #[serde(rename = "orderID")]
    order_id: Option<String>,
    status: String,
}
#[derive(Deserialize)]
struct OpenOrder {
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
fn matched(text: &str) -> Result<i64> {
    match Qty::from_decimal_str(text) {
        Ok(q) => Ok(q.micros()),
        Err(TypesError::Zero) => Ok(0),
        Err(e) => Err(e.into()),
    }
}
fn event(
    reply: &Reply,
    order: &Order,
    admit_partial_gtc_matches: bool,
) -> Result<Option<(OrderEvent, i64)>> {
    if order.terminal() && (order.version == 1 || !order.core().risk().needs_reconcile()) {
        return Ok(None);
    }
    if reply.method == "DELETE" {
        return Ok((reply.status == 0).then_some((OrderEvent::CancelReplyLost, order.matched())));
    }
    if reply.status == 0 || reply.status == 404 || reply.status >= 500 {
        return Ok(None);
    }
    if reply.status != 200 {
        return Ok(None);
    }
    let hash = format!("0x{}", hex::encode(order.hash));
    if reply.method == "POST" {
        let post: Post = serde_json::from_slice(&reply.body)?;
        if !post.success {
            return Ok(None);
        }
        // Delayed acceptance can omit the id. It proves neither acceptance nor absence.
        if post.order_id.is_none() {
            return Ok(None);
        }
        require(
            post.order_id.as_deref() == Some(&hash),
            "POST hash mismatch",
        )?;
        return match post.status.to_ascii_uppercase().as_str() {
            "LIVE" => Ok(Some((OrderEvent::PlaceAccepted, order.matched()))),
            "DELAYED" | "PENDING" | "MATCHED" => Ok(None),
            _ => Err(Error::Invalid("POST status")),
        };
    }
    require(reply.method == "GET", "unexpected HTTP method")?;
    let Some(observed) = serde_json::from_slice::<Option<OpenOrder>>(&reply.body)? else {
        return Ok(None);
    };
    require(
        observed.id == hash
            && observed.owner == order.owner_ref
            && observed
                .maker_address
                .eq_ignore_ascii_case(&format!("0x{}", hex::encode(order.identity.maker))),
        "order identity mismatch",
    )?;
    require(
        InstrumentId::from_decimal_str(&observed.asset_id)? == order.intent.instrument()
            && observed.side == order.input.side
            && Price::from_decimal_str(&observed.price)? == order.intent.price()
            && Qty::from_decimal_str(&observed.original_size)? == order.intent.signed_shares()
            && observed.expiration.parse::<u64>().ok() == Some(order.input.expiration)
            && observed.order_type == order.input.order_type,
        "order economics mismatch",
    )?;
    let amount = matched(&observed.size_matched)?;
    require(
        (amount >= order.matched()
            || (order.version >= 2
                && order.executed().reversed > 0
                && amount == order.executed().net))
            && (order.intent.budget().is_some() || amount <= order.intent.signed_shares().micros()),
        "cumulative fill mismatch",
    )?;
    require(
        matches!(observed.status.as_str(), "LIVE" | "MATCHED" | "CANCELED"),
        "invalid status",
    )?;
    if order.version >= 2 && order.core().risk().needs_reconcile() && observed.status == "LIVE" {
        require(
            amount >= order.matched().max(order.executed().gross)
                && (!order.terminal()
                    || (order.intent.budget().is_none()
                        && amount == order.intent.signed_shares().micros())),
            "resting quantity increased after reversal",
        )?;
    }
    let event = if order.intent.budget().is_some() {
        match observed.status.as_str() {
            "MATCHED" => OrderEvent::Full(Qty::new(amount)?),
            "CANCELED" => OrderEvent::Canceled(Qty::new(amount).ok()),
            _ if amount > 0 => OrderEvent::Partial(Qty::new(amount)?),
            _ => OrderEvent::Adopted,
        }
    } else if amount == order.intent.signed_shares().micros() {
        OrderEvent::Full(Qty::new(amount)?)
    } else if observed.status == "CANCELED" {
        OrderEvent::Canceled(Qty::new(amount).ok())
    } else {
        // The live CLOB has reported MATCHED with a share count below the
        // signed GTC quantity. Book the verified progress without granting a
        // terminal state or releasing the remainder on this report alone.
        let partial_match = admit_partial_gtc_matches
            && order.version >= 2
            && order.intent.order_type() == pm_types::OrderType::Gtc
            && observed.status == "MATCHED"
            && amount > 0;
        require(
            observed.status == "LIVE" || partial_match,
            "incomplete MATCHED order",
        )?;
        if amount > 0 {
            OrderEvent::Partial(Qty::new(amount)?)
        } else {
            OrderEvent::Adopted
        }
    };
    // Reject quantities whose exact micro-collateral cannot be represented.
    if order.version == 1 && amount > order.matched() {
        pm_types::notional(
            order.intent.price(),
            Qty::new(
                amount
                    .checked_sub(order.matched())
                    .ok_or(TypesError::Overflow)?,
            )?,
        )?;
    }
    Ok(Some((event, amount)))
}
pub fn classify_with_policy(
    seq: u64,
    reply: &Reply,
    order: &Order,
    admit_partial_gtc_matches: bool,
) -> Observation {
    let mut observation = Observation {
        response_seq: seq,
        id: reply.id,
        state: format!("{:?}", order.state()),
        matched: order.matched(),
        alarm: false,
        definitive: false,
    };
    match event(reply, order, admit_partial_gtc_matches).and_then(|e| {
        e.map(|(event, amount)| {
            Ok((
                if order.version >= 2 && order.terminal() {
                    order.state()
                } else {
                    pm_oms::apply(Some(order.state()), event)?
                        .ok_or(Error::Invalid("missing state"))?
                },
                amount.max(order.matched()),
            ))
        })
        .transpose()
    }) {
        Ok(Some((state, amount))) => {
            observation.state = format!("{state:?}");
            observation.matched = amount;
            observation.definitive = order.version >= 2 && reply.method == "GET";
        }
        Ok(None) => {}
        Err(_) => observation.alarm = true,
    }
    observation
}

#[cfg(feature = "auto-strategy")]
pub(crate) fn wvm_post_rejection(seq: u64, reply: &Reply, order: &Order) -> Option<Observation> {
    if reply.method != "POST"
        || reply.status != 400
        || order.state() != pm_oms::OrderState::Unknown
        || order.matched() != 0
        || order.executed().gross != 0
    {
        return None;
    }
    let evidence = reply.auth.as_ref()?;
    let is_exact = |body: &[u8]| {
        evidence.class == "object"
            && evidence.response_len == body.len()
            && evidence.response_sha256 == pm_codec::sha256(body)
    };
    let rejected = is_exact(br#"{"error":"Invalid order payload"}"#)
        || (order.input.post_only
            && is_exact(br#"{"error":"invalid post-only order: order crosses book"}"#));
    rejected.then(|| Observation {
        response_seq: seq,
        id: reply.id,
        state: "Rejected".into(),
        matched: 0,
        alarm: false,
        definitive: true,
    })
}

#[cfg(test)]
pub fn classify(seq: u64, reply: &Reply, order: &Order) -> Observation {
    classify_with_policy(seq, reply, order, false)
}
