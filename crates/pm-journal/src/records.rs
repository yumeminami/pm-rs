//! In the slice B design, Prepared retains the full signed V2 POST bytes without parsing them.
//! Expiration (UnixSeconds) and intent_id (IntentId) use decimal. OrderType uses its ASCII name.
use crate::{
    kinds::{CANCEL, PREPARED},
    JournalError,
    JournalError::MalformedRequest,
};
use pm_codec::{decode_at, MAX_PAYLOAD};
use pm_risk::{Hold, Reservation};
use pm_types::{notional, Intent, IntentId, OrderType, Side, UnixSeconds};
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
pub(crate) fn hex(bytes: &[u8]) -> String {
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
pub(crate) fn unhex(s: &str) -> Result<Vec<u8>> {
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
pub(crate) fn digest(s: &str) -> Result<[u8; 32]> {
    if s.len() != 64 {
        return Err(MalformedRequest);
    }
    unhex(s)?.try_into().map_err(|_| MalformedRequest)
}

pub(crate) fn order_type_name(order_type: OrderType) -> &'static str {
    match order_type {
        OrderType::Gtd => "Gtd",
        OrderType::Gtc => "Gtc",
        OrderType::Fak => "Fak",
        OrderType::Fok => "Fok",
    }
}

pub(crate) fn decimal(value: &str) -> Result<u64> {
    if (value.len() > 1 && value.starts_with('0')) || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(MalformedRequest);
    }
    value.parse().map_err(|_| MalformedRequest)
}

impl Prepared {
    /// Preparing and appending both require a live reservation.
    /// ```compile_fail,E0624
    /// use pm_types::{UnixSeconds, OrderType, IntentId};
    /// let _ = pm_journal::Prepared::new(vec![1], UnixSeconds::new(0), OrderType::Fok,
    ///     IntentId::new(1).unwrap(), [0;32], [0;32]);
    /// ```
    /// ```compile_fail,E0061
    /// fn prepare(i: pm_types::Intent) {
    ///     let _ = pm_journal::Prepared::from_intent(i, vec![], [0;32], [0;32]);
    /// }
    /// ```
    /// ```compile_fail,E0061
    /// fn append(w: &mut pm_journal::Writer, p: pm_journal::Prepared) {
    ///     let _ = w.append_prepared(0, 0, p);
    /// }
    /// ```
    /// ```compile_fail,E0382
    /// fn append(w: &mut pm_journal::Writer, p: pm_journal::Prepared, r: pm_risk::Reservation) {
    ///     r.release(pm_risk::ReleaseReason::Canceled).unwrap();
    ///     let _ = w.append_prepared(0, 0, p, &r);
    /// }
    /// ```
    pub fn from_intent(
        intent: Intent,
        reservation: &Reservation,
        signed_order: Vec<u8>,
        order_hash: [u8; 32],
        sig_sha256: [u8; 32],
    ) -> Result<Self> {
        if reservation.reserved_intent() != intent {
            return Err(JournalError::Reservation);
        }
        let prepared = Self::new(
            signed_order,
            intent.expiration(),
            intent.order_type(),
            intent.id(),
            order_hash,
            sig_sha256,
        )?;
        prepared.check_envelope(reservation)?;
        Ok(prepared)
    }

    pub(crate) fn check_envelope(&self, reservation: &Reservation) -> Result<()> {
        let intent = reservation.reserved_intent();
        let hold = match intent.side() {
            Side::Buy => Hold::Cash(match intent.budget() {
                Some(b) => b.cash(),
                None => notional(intent.price(), intent.signed_shares())
                    .map_err(|_| JournalError::Reservation)?,
            }),
            Side::Sell => Hold::Shares(Some(intent.signed_shares())),
        };
        if reservation.intent() != self.intent_id || reservation.held() != hold {
            return Err(JournalError::Reservation);
        }
        if self.order_type != intent.order_type() || self.expiration != intent.expiration() {
            return Err(MalformedRequest);
        }
        let amounts = pm_oms::intent_amounts(intent).map_err(|_| MalformedRequest)?;
        crate::envelope::check(
            &self.signed_order,
            self.order_type,
            self.expiration.seconds(),
            intent.side(),
            amounts,
            intent.instrument(),
            &self.sig_sha256,
        )
    }

    pub(crate) fn new(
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
pub(crate) fn fields<'a>(payload: &'a [u8], keys: &[&str]) -> Result<BTreeMap<&'a str, &'a str>> {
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
            "Gtc" => OrderType::Gtc,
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

#[derive(Default)]
pub(crate) struct PreparedIndex {
    pub ids: BTreeSet<IntentId>,
    pub hashes: BTreeSet<[u8; 32]>,
}

pub(crate) fn durable_prepared_index(
    mut bytes: &[u8],
) -> std::result::Result<PreparedIndex, ErrorKind> {
    let mut index = PreparedIndex::default();
    while !bytes.is_empty() {
        let record = decode_at(bytes, 0).map_err(|_| ErrorKind::InvalidData)?;
        index.observe(record)?;
        bytes = bytes
            .get(record.total_len()..)
            .ok_or(ErrorKind::InvalidData)?;
    }
    Ok(index)
}
impl PreparedIndex {
    pub(crate) fn observe(
        &mut self,
        record: pm_codec::RecordView<'_>,
    ) -> std::result::Result<(), ErrorKind> {
        if record.header.kind == PREPARED {
            let (id, hash) = if record.payload.starts_with(b"private=") {
                let receipt = crate::decode_prepared_receipt(record.payload)
                    .map_err(|_| ErrorKind::InvalidData)?;
                (receipt.intent_id(), *receipt.order_hash())
            } else {
                let prepared =
                    decode_prepared(record.payload).map_err(|_| ErrorKind::InvalidData)?;
                (prepared.intent_id(), *prepared.order_hash())
            };
            if !self.ids.insert(id) || !self.hashes.insert(hash) {
                return Err(ErrorKind::InvalidData);
            }
        } else if record.header.kind == CANCEL {
            decode_cancel(record.payload).map_err(|_| ErrorKind::InvalidData)?;
        }
        Ok(())
    }
}
