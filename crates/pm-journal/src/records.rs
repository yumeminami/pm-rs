//! In the slice B design, Prepared retains the full signed V2 POST bytes without parsing them.
//! Expiration (UnixSeconds) and intent_id (IntentId) use decimal. OrderType uses its ASCII name.
use crate::{
    kinds::{CANCEL, PREPARED},
    JournalError,
    JournalError::MalformedRequest,
};
use pm_codec::{decode_at, MAX_PAYLOAD};
use pm_types::{Intent, IntentId, OrderType, UnixSeconds};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;

type Result<T> = std::result::Result<T, JournalError>;

#[derive(Debug, PartialEq, Eq)]
pub struct Prepared {
    signed_order: Vec<u8>,
    expiration: UnixSeconds,
    order_type: OrderType,
    intent_id: IntentId,
    order_hash: [u8; 32],
    sig_sha256: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    OrderHash([u8; 32]),
    OrderId(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Cancel {
    target: Target,
    request: Option<Vec<u8>>,
}

fn fits(len: usize) -> Result<()> {
    if u32::try_from(len).is_ok_and(|n| n <= MAX_PAYLOAD) {
        Ok(())
    } else {
        Err(MalformedRequest)
    }
}
fn hex_len(bytes: &[u8]) -> usize {
    bytes.len().saturating_mul(2)
}
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(hex_len(bytes));
    for &b in bytes {
        for n in [b >> 4, b & 15] {
            out.push(char::from(if n < 10 {
                b'0'.wrapping_add(n)
            } else {
                b'a'.wrapping_add(n.wrapping_sub(10))
            }));
        }
    }
    out
}
fn unhex(s: &str) -> Result<Vec<u8>> {
    fn digit(b: u8) -> Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b.wrapping_sub(b'0')),
            b'a'..=b'f' => Ok(b.wrapping_sub(b'a').wrapping_add(10)),
            _ => Err(MalformedRequest),
        }
    }
    let (pairs, tail) = s.as_bytes().as_chunks::<2>();
    if !tail.is_empty() {
        return Err(MalformedRequest);
    }
    pairs
        .iter()
        .map(|[a, b]| Ok(digit(*a)? << 4 | digit(*b)?))
        .collect()
}
fn digest(s: &str) -> Result<[u8; 32]> {
    if s.len() != 64 {
        return Err(MalformedRequest);
    }
    unhex(s)?.try_into().map_err(|_| MalformedRequest)
}

fn order_type_name(order_type: OrderType) -> &'static str {
    match order_type {
        OrderType::Gtd => "Gtd",
        OrderType::Fak => "Fak",
        OrderType::Fok => "Fok",
    }
}

fn decimal(value: &str) -> Result<u64> {
    if (value.len() > 1 && value.starts_with('0')) || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(MalformedRequest);
    }
    value.parse().map_err(|_| MalformedRequest)
}

impl Prepared {
    pub fn from_intent(
        intent: Intent,
        signed_order: Vec<u8>,
        order_hash: [u8; 32],
        sig_sha256: [u8; 32],
    ) -> Result<Self> {
        let prepared = Self::new(
            signed_order,
            intent.expiration(),
            intent.order_type(),
            intent.id(),
            order_hash,
            sig_sha256,
        )?;
        prepared.check_envelope()?;
        Ok(prepared)
    }

    pub(crate) fn check_envelope(&self) -> Result<()> {
        crate::envelope::check(
            &self.signed_order,
            self.order_type,
            self.expiration.seconds(),
        )
    }

    pub fn new(
        signed_order: Vec<u8>,
        expiration: UnixSeconds,
        order_type: OrderType,
        intent_id: IntentId,
        order_hash: [u8; 32],
        sig_sha256: [u8; 32],
    ) -> Result<Self> {
        if signed_order.is_empty() || (order_type == OrderType::Gtd) != (expiration.seconds() > 0) {
            return Err(MalformedRequest);
        }
        const FIXED: usize =
            "signed_order=\texpiration=\torder_type=\tintent_id=\torder_hash=\tsig_sha256=".len()
                + 128;
        fits(
            [
                hex_len(&signed_order),
                expiration.seconds().to_string().len(),
                order_type_name(order_type).len(),
                intent_id.get().to_string().len(),
            ]
            .into_iter()
            .fold(FIXED, usize::saturating_add),
        )?;
        Ok(Self {
            signed_order,
            expiration,
            order_type,
            intent_id,
            order_hash,
            sig_sha256,
        })
    }
    pub fn signed_order(&self) -> &[u8] {
        &self.signed_order
    }
    pub fn expiration(&self) -> UnixSeconds {
        self.expiration
    }
    pub fn order_type(&self) -> OrderType {
        self.order_type
    }
    pub fn intent_id(&self) -> IntentId {
        self.intent_id
    }
    pub fn order_hash(&self) -> &[u8; 32] {
        &self.order_hash
    }
    pub fn sig_sha256(&self) -> &[u8; 32] {
        &self.sig_sha256
    }
    pub(crate) fn into_signed_order(self) -> Vec<u8> {
        self.signed_order
    }
    pub(crate) fn payload(&self) -> String {
        format!(
            "signed_order={}\texpiration={}\torder_type={}\tintent_id={}\torder_hash={}\tsig_sha256={}",
            hex(&self.signed_order),
            self.expiration.seconds(),
            order_type_name(self.order_type),
            self.intent_id.get(),
            hex(&self.order_hash),
            hex(&self.sig_sha256),
        )
    }
}

impl Cancel {
    pub fn new(target: Target, request: Option<Vec<u8>>) -> Result<Self> {
        let len = match &target {
            Target::OrderHash(_) => const { "order_hash=0x".len() + 64 },
            Target::OrderId(id) if (1..=128).contains(&id.len()) => {
                "order_id=".len().saturating_add(hex_len(id.as_bytes()))
            }
            _ => return Err(MalformedRequest),
        };
        if let Some(body) = &request {
            fits(
                len.saturating_add("\trequest=".len())
                    .saturating_add(hex_len(body)),
            )?;
        }
        Ok(Self { target, request })
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub(crate) fn into_request(self) -> Vec<u8> {
        self.request.unwrap_or_default()
    }
    pub fn request(&self) -> Option<&[u8]> {
        self.request.as_deref()
    }
    pub(crate) fn payload(&self) -> String {
        let mut out = match &self.target {
            Target::OrderHash(h) => format!("order_hash=0x{}", hex(h)),
            Target::OrderId(s) => format!("order_id={}", hex(s.as_bytes())),
        };
        if let Some(body) = &self.request {
            out.push_str("\trequest=");
            out.push_str(&hex(body));
        }
        out
    }
}
fn fields<'a>(payload: &'a [u8], keys: &[&str]) -> Result<BTreeMap<&'a str, &'a str>> {
    fits(payload.len())?;
    let mut out = BTreeMap::new();
    for field in std::str::from_utf8(payload)
        .map_err(|_| MalformedRequest)?
        .split('\t')
    {
        let (k, v) = field.split_once('=').ok_or(MalformedRequest)?;
        if !keys.contains(&k) || out.insert(k, v).is_some() {
            return Err(MalformedRequest);
        }
    }
    Ok(out)
}
pub fn decode_prepared(payload: &[u8]) -> Result<Prepared> {
    let f = fields(
        payload,
        &[
            "signed_order",
            "expiration",
            "order_type",
            "intent_id",
            "order_hash",
            "sig_sha256",
        ],
    )?;
    let get = |k: &str| f.get(k).copied().ok_or(MalformedRequest);
    Prepared::new(
        unhex(get("signed_order")?)?,
        UnixSeconds::new(decimal(get("expiration")?)?),
        match get("order_type")? {
            "Gtd" => OrderType::Gtd,
            "Fak" => OrderType::Fak,
            "Fok" => OrderType::Fok,
            _ => return Err(MalformedRequest),
        },
        IntentId::new(decimal(get("intent_id")?)?).map_err(|_| MalformedRequest)?,
        digest(get("order_hash")?)?,
        digest(get("sig_sha256")?)?,
    )
}
pub fn decode_cancel(payload: &[u8]) -> Result<Cancel> {
    let f = fields(payload, &["order_hash", "order_id", "request"])?;
    let target = match (f.get("order_hash"), f.get("order_id")) {
        (Some(h), None) => {
            Target::OrderHash(digest(h.strip_prefix("0x").ok_or(MalformedRequest)?)?)
        }
        (None, Some(id)) => {
            Target::OrderId(String::from_utf8(unhex(id)?).map_err(|_| MalformedRequest)?)
        }
        _ => return Err(MalformedRequest),
    };
    Cancel::new(target, f.get("request").map(|s| unhex(s)).transpose()?)
}

pub(crate) fn durable_intents(
    mut bytes: &[u8],
) -> std::result::Result<BTreeSet<IntentId>, ErrorKind> {
    let mut ids = BTreeSet::new();
    while !bytes.is_empty() {
        let record = decode_at(bytes, 0).map_err(|_| ErrorKind::InvalidData)?;
        if record.header.kind == PREPARED {
            let id = decode_prepared(record.payload)
                .map_err(|_| ErrorKind::InvalidData)?
                .intent_id();
            if !ids.insert(id) {
                return Err(ErrorKind::InvalidData);
            }
        } else if record.header.kind == CANCEL {
            decode_cancel(record.payload).map_err(|_| ErrorKind::InvalidData)?;
        }
        bytes = bytes
            .get(record.total_len()..)
            .ok_or(ErrorKind::InvalidData)?;
    }
    Ok(ids)
}
