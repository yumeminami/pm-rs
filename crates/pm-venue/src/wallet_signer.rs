//! Explicit signer role; bytes or RPC replies never choose or downgrade it.
use crate::{require, Error, Result};
use pm_sign::{Domain, EoaSigner, Order};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WalletSigner {
    #[default]
    Owner,
    SessionKey,
}
impl WalletSigner {
    pub fn is_owner(&self) -> bool {
        *self == Self::Owner
    }
    pub fn authorization_version(self) -> u8 {
        match self {
            Self::Owner => 1,
            Self::SessionKey => 2,
        }
    }
    pub fn signature_len(self, signature_type: u8) -> Result<usize> {
        match (self, signature_type) {
            (Self::Owner, 0) => Ok(65),
            (Self::Owner, 3) => Ok(pm_sign::POLY_1271_SIGNATURE_LEN),
            (Self::SessionKey, 3) => Ok(pm_sign::POLY_1271_SESSION_SIGNATURE_LEN),
            _ => Err(Error::Field("unsupported wallet signer/type")),
        }
    }
    pub fn sign(self, domain: &Domain, order: &Order, signer: &EoaSigner) -> Result<Vec<u8>> {
        self.signature_len(order.signature_type)?;
        let signature = match (self, order.signature_type) {
            (Self::Owner, 0) => {
                require(
                    order.maker == order.signer
                        && signer.address().map_err(|_| Error::Field("order signer"))?
                            == order.signer,
                    "EOA order identity",
                )?;
                pm_sign::order_digest(domain, order)
                    .and_then(|h| signer.sign(&h))
                    .map(|s| s.to_vec())
            }
            (Self::Owner, 3) => signer.sign_poly1271(domain, order).map(|s| s.to_vec()),
            (Self::SessionKey, 3) => signer
                .sign_poly1271_session(domain, order)
                .map(|s| s.to_vec()),
            _ => return Err(Error::Field("unsupported wallet signer/type")),
        };
        signature.map_err(|_| Error::Field("order signature"))
    }
    pub fn verify(
        self,
        domain: &Domain,
        order: &Order,
        signature: &[u8],
        authorizer: &[u8; 20],
    ) -> Result<()> {
        require(
            signature.len() == self.signature_len(order.signature_type)?,
            "wallet signature length/mode",
        )?;
        match (self, order.signature_type) {
            (Self::Owner, 0) => {
                require(
                    order.maker == *authorizer && order.signer == *authorizer,
                    "EOA order identity",
                )?;
                let hash = pm_sign::order_digest(domain, order)
                    .map_err(|_| Error::Field("order digest"))?;
                pm_sign::verify_eoa(
                    &hash,
                    signature
                        .try_into()
                        .map_err(|_| Error::Field("EOA signature length"))?,
                    authorizer,
                )
            }
            (Self::Owner, 3) => pm_sign::verify_poly1271(domain, order, signature, authorizer),
            (Self::SessionKey, 3) => {
                pm_sign::verify_poly1271_session(domain, order, signature, authorizer)
            }
            _ => return Err(Error::Field("unsupported wallet signer/type")),
        }
        .map_err(|_| Error::Field("wallet signature"))
    }
}
