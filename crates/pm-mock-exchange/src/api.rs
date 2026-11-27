//! CLOB handlers for submitting, querying, listing and canceling orders.
use crate::{
    http::{Request, Response},
    state::State,
    Domain, Error, Result,
};

/// Dispatch an authenticated request and persist each accepted mutation before returning.
pub fn handle(_request: &Request, _state: &mut State, _domain: &Domain) -> Result<Response> {
    Err(Error::NotImplemented)
}
