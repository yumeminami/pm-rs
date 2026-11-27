//! Fixed test credential for the POLY-API-KEY header.
use crate::{Error, Result};

/// Credential accepted by the localhost mock.
pub const CREDENTIAL: &str = "pm-mock-test-credential";

/// Check the supplied header value. Missing and incorrect values map to HTTP 401.
pub fn check(value: Option<&str>) -> Result<()> {
    if value == Some(CREDENTIAL) {
        Ok(())
    } else {
        Err(Error::Auth)
    }
}
