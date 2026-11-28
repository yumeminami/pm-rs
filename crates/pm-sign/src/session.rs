//! Canonical deposit-wallet session envelope around the existing ERC-7739
//! signature. No session enrollment or permission inference. See ENGINE_SLICE.
use crate::{verify_poly1271, word, Domain, EoaSigner, Order, SignError, POLY_1271_SIGNATURE_LEN};

const PADDING: usize = (32 - POLY_1271_SIGNATURE_LEN % 32) % 32;
const INNER_START: usize = 128;
const INNER_END: usize = INNER_START + POLY_1271_SIGNATURE_LEN;
pub const POLY_1271_SESSION_SIGNATURE_LEN: usize = INNER_END + PADDING + 32;
const MAGIC: [u8; 32] = [
    0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92,
    0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92, 0x64, 0x92,
];

fn wrap_session(
    authorizer: &[u8; 20],
    inner: &[u8; POLY_1271_SIGNATURE_LEN],
) -> Result<[u8; POLY_1271_SESSION_SIGNATURE_LEN], SignError> {
    let mut envelope = [0; POLY_1271_SESSION_SIGNATURE_LEN];
    let mut offset = 0usize;
    // ABI tuple head: signer ID, reserved zero word, offset to dynamic bytes.
    // Tail: inner length, inner bytes, canonical zero padding, then the marker.
    for part in [
        word(authorizer)?.as_slice(),
        &[0; 32],
        &word(&[96])?,
        &word(&POLY_1271_SIGNATURE_LEN.to_be_bytes())?,
        inner.as_slice(),
        &[0; PADDING],
        &MAGIC,
    ] {
        let end = offset.checked_add(part.len()).ok_or(SignError::Field)?;
        envelope
            .get_mut(offset..end)
            .ok_or(SignError::Field)?
            .copy_from_slice(part);
        offset = end;
    }
    Ok(envelope)
}

pub fn verify_poly1271_session(
    domain: &Domain,
    order: &Order,
    signature: &[u8],
    authorizer: &[u8; 20],
) -> Result<(), SignError> {
    if signature.len() != POLY_1271_SESSION_SIGNATURE_LEN {
        return Err(SignError::Signature);
    }
    let inner: &[u8; POLY_1271_SIGNATURE_LEN] = signature
        .get(INNER_START..INNER_END)
        .ok_or(SignError::Signature)?
        .try_into()
        .map_err(|_| SignError::Signature)?;
    verify_poly1271(domain, order, inner, authorizer)?;
    if signature != wrap_session(authorizer, inner)? {
        return Err(SignError::Signature);
    }
    Ok(())
}
impl EoaSigner {
    pub fn sign_poly1271_session(
        &self,
        domain: &Domain,
        order: &Order,
    ) -> Result<[u8; POLY_1271_SESSION_SIGNATURE_LEN], SignError> {
        wrap_session(&self.address()?, &self.sign_poly1271(domain, order)?)
    }
}
