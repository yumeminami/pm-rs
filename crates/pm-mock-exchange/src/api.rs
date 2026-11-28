//! Authenticated CLOB routes. Accepted mutations reach the snapshot before acknowledgement.
use crate::{
    hash::{digest, Word},
    http::{Request, Response},
    json::{self, quote, Value},
    knobs::{now_ns, FirstRead, Knobs},
    numbers::{bytes, decimal, fixed, hex, price, word},
    state::{State, Status, StoredOrder},
    Domain, Error, Order, Result,
};

/// Mock condition ID for POST envelopes that omit the market.
pub const FAKE_CONDITION_ID: &str =
    "0x0000000000000000000000000000000000000000000000000000000000000000";

fn order(v: &Value) -> Result<Order> {
    let numeric = |key| word(v.field(key)?.number()?);
    Ok(Order {
        salt: numeric("salt")?,
        maker: bytes(v.field("maker")?.string()?)?,
        signer: bytes(v.field("signer")?.string()?)?,
        token_id: numeric("tokenId")?,
        maker_amount: numeric("makerAmount")?,
        taker_amount: numeric("takerAmount")?,
        side: match v.field("side")?.string()? {
            "BUY" => 0,
            "SELL" => 1,
            _ => return Err(Error::BadRequest),
        },
        signature_type: v
            .field("signatureType")?
            .number()?
            .parse()
            .map_err(|_| Error::BadRequest)?,
        timestamp: numeric("timestamp")?,
        metadata: bytes(v.field("metadata")?.string()?)?,
        builder: bytes(v.field("builder")?.string()?)?,
    })
}
// The stored market comes from the envelope or, when omitted, the fixed mock condition ID.
fn open_order(id: &Word, s: &StoredOrder) -> Result<String> {
    let o = &s.order;
    let (side, cost, size) = if o.side == 0 {
        ("BUY", o.maker_amount, o.taker_amount)
    } else {
        ("SELL", o.taker_amount, o.maker_amount)
    };
    Ok(format!(
        r#"{{"id":"{}","status":"{}","asset_id":"{}","side":"{side}","price":"{}","original_size":"{}","size_matched":"{}","expiration":{},"owner":{},"maker_address":"{}","order_type":{},"market":{}}}"#,
        hex(id),
        s.status.text(),
        decimal(o.token_id),
        price(cost, size)?,
        fixed(&decimal(size)),
        fixed(&decimal(s.size_matched)),
        quote(&s.expiration),
        quote(&s.owner),
        hex(&o.maker),
        quote(&s.order_type),
        quote(&s.market)
    ))
}

fn response(status: u16, body: String, hash: Option<String>) -> Response {
    Response {
        status,
        body: body.into_bytes(),
        hash,
    }
}

impl Error {
    pub fn response(&self) -> Response {
        let (status, message, id) = match self {
            Error::Auth => (401, "Unauthorized".into(), None),
            Error::Duplicate(id) => (
                400,
                format!("order {id} is invalid. Duplicated."),
                Some(id.clone()),
            ),
            Error::NotFound(id) => (404, "Order not found".into(), Some(id.clone())),
            Error::Snapshot(id, _) => (500, "Could not persist order".into(), Some(id.clone())),
            Error::Io(_) => (500, "I/O failure".into(), None),
            _ => (400, "Bad request".into(), None),
        };
        response(status, format!(r#"{{"error":{}}}"#, quote(&message)), id)
    }
}
pub fn handle(
    request: &Request,
    state: &mut State,
    domain: &Domain,
    knobs: &mut Knobs,
) -> Result<Response> {
    if request.method == "POST" && request.path == "/order" {
        state.record_post()?;
    }
    crate::auth::check(request.credential.as_deref())?;
    let owned =
        |s: &StoredOrder| !knobs.user_scoped_404 || request.owner.as_deref() == Some(&s.owner);
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/pm-control/catch-up") => {
            state.catch_up()?;
            Ok(response(200, "{}".into(), None))
        }
        ("POST", "/pm-control/apply-pending") => {
            state.apply_pending()?;
            Ok(response(200, "{}".into(), None))
        }
        ("POST", "/order") => post_order(request, state, domain, knobs),
        ("GET", "/data/orders") => {
            let now = if knobs.list_lag > 0 { now_ns()? } else { 0 };
            let lag = std::time::Duration::from_secs(knobs.list_lag).as_nanos();
            let data = state
                .orders
                .iter()
                .filter(|(_, s)| {
                    s.status == Status::Live
                        && owned(s)
                        && s.accepted_at.is_none_or(|t| now.saturating_sub(t) >= lag)
                })
                .map(|(id, s)| open_order(id, s))
                .collect::<Result<Vec<_>>>()?
                .join(",");
            Ok(response(
                200,
                format!(r#"{{"data":[{data}],"next_cursor":"LTE="}}"#),
                None,
            ))
        }
        ("GET", path) if path.starts_with("/data/order/") => {
            let key = bytes(path.strip_prefix("/data/order/").ok_or(Error::BadRequest)?)?;
            let id = hex(&key);
            let s = state
                .orders
                .get(&key)
                .ok_or_else(|| Error::NotFound(id.clone()))?;
            if s.status == Status::Pending || !owned(s) {
                return Err(Error::NotFound(id));
            }
            if let Some(mode) = knobs.s5c {
                if knobs.seen.insert(key) {
                    return match mode {
                        FirstRead::NotFound => Err(Error::NotFound(id)),
                        FirstRead::Null => Ok(response(200, "null".into(), Some(id))),
                    };
                }
            }
            if knobs.get_null {
                return Ok(response(200, "null".into(), Some(id)));
            }
            Ok(response(200, open_order(&key, s)?, Some(id)))
        }
        ("DELETE", "/order") => {
            let key = bytes(json::parse(&request.body)?.field("orderID")?.string()?)?;
            let id = hex(&key);
            let s = state
                .orders
                .get_mut(&key)
                .filter(|s| owned(s))
                .ok_or_else(|| Error::NotFound(id.clone()))?;
            let canceled = if s.status == Status::Live {
                let matched = s.size_matched;
                let full_size = if s.order.side == 0 {
                    s.order.taker_amount
                } else {
                    s.order.maker_amount
                };
                let status = if knobs.fill_during_cancel {
                    s.size_matched = full_size;
                    Status::Matched
                } else {
                    if knobs.fill_during_cancel_partial {
                        let mut carry = 0;
                        for (out, byte) in s.size_matched.iter_mut().zip(full_size) {
                            *out = carry | (byte >> 1);
                            carry = byte << 7;
                        }
                    }
                    Status::Canceled
                };
                s.status = status;
                if let Err(e) = state.persist() {
                    if let Some(s) = state.orders.get_mut(&key) {
                        s.status = Status::Live;
                        s.size_matched = matched;
                    }
                    return Err(Error::Snapshot(id, Box::new(e)));
                }
                status == Status::Canceled
            } else {
                false
            };
            let body = if canceled {
                format!(r#"{{"canceled":["{id}"],"not_canceled":{{}}}}"#)
            } else {
                format!(
                    r#"{{"canceled":[],"not_canceled":{{"{id}":"already canceled or matched"}}}}"#
                )
            };
            Ok(response(200, body, Some(id)))
        }
        _ => Ok(response(404, r#"{"error":"Not found"}"#.into(), None)),
    }
}

fn post_order(
    request: &Request,
    state: &mut State,
    domain: &Domain,
    knobs: &Knobs,
) -> Result<Response> {
    let envelope = json::parse(&request.body)?;
    let v = envelope.field("order")?;
    let order = order(v)?;
    // The independent mock hashes supported fields; signature validity is a
    // separate oracle. Accept type 3 to exercise DepositWallet orchestration.
    if !matches!(order.signature_type, 0 | 3)
        || order.maker_amount == [0; 32]
        || order.taker_amount == [0; 32]
    {
        return Err(Error::BadRequest);
    }
    let order_type = envelope.field("orderType")?.string()?.into();
    let market = envelope
        .field("market")
        .ok()
        .map(Value::string)
        .transpose()?
        .unwrap_or(FAKE_CONDITION_ID)
        .to_owned();
    v.field("signature")?.string()?;
    let expiration = v.field("expiration")?.number()?;
    word(expiration)?;
    let owner = envelope.field("owner")?.string()?.into();
    let key = digest(domain, &order)?;
    let id = hex(&key);
    if state.orders.contains_key(&key) {
        return Err(Error::Duplicate(id));
    }
    let status = if knobs.s5d {
        Status::Pending
    } else if knobs.invalid_status {
        Status::Invalid
    } else {
        Status::Live
    };
    state.orders.insert(
        key,
        StoredOrder {
            order,
            expiration: expiration.into(),
            order_type,
            market,
            owner,
            status,
            accepted_at: (knobs.list_lag > 0).then(now_ns).transpose()?,
            size_matched: [0; 32],
        },
    );
    if let Err(e) = state.persist() {
        state.orders.remove(&key);
        return Err(Error::Snapshot(id, Box::new(e)));
    }
    if status == Status::Invalid {
        return Ok(response(
            400,
            r#"{"errorMsg":"MARKET_NOT_READY"}"#.into(),
            Some(id),
        ));
    }
    Ok(response(
        200,
        if status == Status::Pending {
            r#"{"success":true,"status":"pending"}"#.into()
        } else {
            format!(
                r#"{{"success":true,"orderID":"{id}","status":"{}"}}"#,
                status.text().to_ascii_lowercase()
            )
        },
        Some(id),
    ))
}
