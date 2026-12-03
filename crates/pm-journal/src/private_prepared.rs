//! Authenticated request bytes stay in the process-local outbox, never on disk.
//! See ENGINE_SLICE, Authenticated order transport and redacted preparation.
use crate::{records, JournalError, Prepared};
use pm_oms::Submission;
use pm_risk::Reservation;
use pm_types::{Intent, IntentId, OrderType, UnixSeconds};
type Result<T> = std::result::Result<T, JournalError>;
use JournalError::MalformedRequest;

/// Public evidence of the exact request. It cannot authorize a send on replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedReceipt {
    request_sha256: [u8; 32],
    request_len: u64,
    expiration: UnixSeconds,
    order_type: OrderType,
    post_only: bool,
    intent_id: IntentId,
    order_hash: [u8; 32],
    sig_sha256: [u8; 32],
}
impl PreparedReceipt {
    pub fn request_sha256(&self) -> &[u8; 32] {
        &self.request_sha256
    }
    pub fn request_len(&self) -> u64 {
        self.request_len
    }
    pub fn expiration(&self) -> UnixSeconds {
        self.expiration
    }
    pub fn order_type(&self) -> OrderType {
        self.order_type
    }
    pub fn post_only(&self) -> bool {
        self.post_only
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
    fn validate(&self) -> Result<()> {
        pm_oms::check_order_options(self.order_type, self.post_only)
            .map_err(|_| MalformedRequest)?;
        if !(1..=65_536).contains(&self.request_len)
            || self.request_sha256 == [0; 32]
            || self.order_hash == [0; 32]
            || self.sig_sha256 == [0; 32]
            || (self.order_type == OrderType::Gtd) != (self.expiration.seconds() > 0)
        {
            return Err(MalformedRequest);
        }
        Ok(())
    }
    pub(crate) fn payload(&self) -> String {
        let version = if self.post_only { 2 } else { 1 };
        let options = if self.post_only { "\tpost_only=1" } else { "" };
        format!("private={version}\trequest_sha256={}\trequest_len={}\texpiration={}\torder_type={}\tintent_id={}\torder_hash={}\tsig_sha256={}{options}",
            records::hex(&self.request_sha256),self.request_len,self.expiration.seconds(),
            records::order_type_name(self.order_type),self.intent_id.get(),records::hex(&self.order_hash),records::hex(&self.sig_sha256))
    }
}

/// No Debug or serialization: this value contains the credential owner and a
/// wallet signature. Only its public receipt is written by append_private_prepared.
pub struct PrivatePrepared {
    pub(crate) checked: Prepared,
    receipt: PreparedReceipt,
}
impl PrivatePrepared {
    pub fn from_intent(
        intent: Intent,
        reservation: &Reservation,
        request: Vec<u8>,
        order_hash: [u8; 32],
        sig_sha256: [u8; 32],
    ) -> Result<Self> {
        Self::from_submission(
            Submission::new(intent, false).map_err(|_| MalformedRequest)?,
            reservation,
            request,
            order_hash,
            sig_sha256,
        )
    }
    pub fn from_submission(
        submission: Submission,
        reservation: &Reservation,
        request: Vec<u8>,
        order_hash: [u8; 32],
        sig_sha256: [u8; 32],
    ) -> Result<Self> {
        let intent = submission.intent();
        let checked = Prepared::from_intent(intent, reservation, request, order_hash, sig_sha256)?;
        let receipt = PreparedReceipt {
            request_sha256: pm_codec::sha256(checked.signed_order()),
            request_len: u64::try_from(checked.signed_order().len())
                .map_err(|_| MalformedRequest)?,
            expiration: checked.expiration(),
            order_type: checked.order_type(),
            post_only: submission.post_only(),
            intent_id: checked.intent_id(),
            order_hash,
            sig_sha256,
        };
        receipt.validate()?;
        Ok(Self { checked, receipt })
    }
    pub fn receipt(&self) -> &PreparedReceipt {
        &self.receipt
    }
    pub(crate) fn into_parts(self) -> (Prepared, PreparedReceipt) {
        (self.checked, self.receipt)
    }
}

pub fn decode_prepared_receipt(payload: &[u8]) -> Result<PreparedReceipt> {
    let fields = records::fields(
        payload,
        &[
            "private",
            "request_sha256",
            "request_len",
            "expiration",
            "order_type",
            "intent_id",
            "order_hash",
            "sig_sha256",
            "post_only",
        ],
    )?;
    let get = |key: &str| fields.get(key).copied().ok_or(MalformedRequest);
    let post_only = match (get("private")?, fields.get("post_only").copied()) {
        ("1", None) => false,
        ("2", Some("1")) => true,
        _ => return Err(MalformedRequest),
    };
    let receipt = PreparedReceipt {
        post_only,
        request_sha256: records::digest(get("request_sha256")?)?,
        request_len: records::decimal(get("request_len")?)?,
        expiration: UnixSeconds::new(records::decimal(get("expiration")?)?),
        order_type: match get("order_type")? {
            "Gtd" => OrderType::Gtd,
            "Gtc" => OrderType::Gtc,
            "Fak" => OrderType::Fak,
            "Fok" => OrderType::Fok,
            _ => return Err(MalformedRequest),
        },
        intent_id: IntentId::new(records::decimal(get("intent_id")?)?)
            .map_err(|_| MalformedRequest)?,
        order_hash: records::digest(get("order_hash")?)?,
        sig_sha256: records::digest(get("sig_sha256")?)?,
    };
    receipt.validate()?;
    Ok(receipt)
}
