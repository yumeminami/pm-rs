//! Authenticated CLOB routes. Accepted mutations reach the snapshot before acknowledgement.
use crate::{
    hash::{digest, Word},
    http::{Request, Response},
    json::{self, quote, Value},
    numbers::{bytes, decimal, fixed, hex, price, word},
    state::{State, Status, StoredOrder},
    Domain, Error, Order, Result,
};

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
fn open_order(id: &Word, s: &StoredOrder) -> Result<String> {
    let o = &s.order;
    let (side, cost, size) = if o.side == 0 {
        ("BUY", o.maker_amount, o.taker_amount)
    } else {
        ("SELL", o.taker_amount, o.maker_amount)
    };
    Ok(format!(
        r#"{{"id":"{}","status":"{}","asset_id":"{}","side":"{side}","price":"{}","original_size":"{}","size_matched":"{}","expiration":{},"owner":{}}}"#,
        hex(id),
        s.status.text(),
        decimal(o.token_id),
        price(cost, size)?,
        fixed(&decimal(size)),
        fixed(&decimal(s.size_matched)),
        quote(&s.expiration),
        quote(&s.owner)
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
pub fn handle(request: &Request, state: &mut State, domain: &Domain) -> Result<Response> {
    if request.method == "POST" && request.path == "/order" {
        state.record_post()?;
    }
    crate::auth::check(request.credential.as_deref())?;
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/order") => {
            let envelope = json::parse(&request.body)?;
            let v = envelope.field("order")?;
            let order = order(v)?;
            if order.signature_type != 0
                || order.maker_amount == [0; 32]
                || order.taker_amount == [0; 32]
            {
                return Err(Error::BadRequest);
            }
            envelope.field("orderType")?.string()?;
            v.field("signature")?.string()?;
            let expiration = v.field("expiration")?.number()?;
            word(expiration)?;
            let owner = envelope.field("owner")?.string()?.into();
            let key = digest(domain, &order)?;
            let id = hex(&key);
            if state.orders.contains_key(&key) {
                return Err(Error::Duplicate(id));
            }
            state.orders.insert(
                key,
                StoredOrder {
                    order,
                    expiration: expiration.into(),
                    owner,
                    status: Status::Live,
                    size_matched: [0; 32],
                },
            );
            if let Err(e) = state.persist() {
                state.orders.remove(&key);
                return Err(Error::Snapshot(id, Box::new(e)));
            }
            Ok(response(
                200,
                format!(r#"{{"success":true,"orderID":"{id}","status":"live"}}"#),
                Some(id),
            ))
        }
        ("GET", "/data/orders") => {
            let data = state
                .orders
                .iter()
                .filter(|(_, s)| s.status == Status::Live)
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
            Ok(response(200, open_order(&key, s)?, Some(id)))
        }
        ("DELETE", "/order") => {
            let key = bytes(json::parse(&request.body)?.field("orderID")?.string()?)?;
            let id = hex(&key);
            let s = state
                .orders
                .get_mut(&key)
                .ok_or_else(|| Error::NotFound(id.clone()))?;
            let body = if s.status == Status::Live {
                s.status = Status::Canceled;
                if let Err(e) = state.persist() {
                    if let Some(s) = state.orders.get_mut(&key) {
                        s.status = Status::Live;
                    }
                    return Err(Error::Snapshot(id, Box::new(e)));
                }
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
