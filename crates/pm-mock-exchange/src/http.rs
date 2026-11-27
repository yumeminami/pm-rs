//! Localhost HTTP/1.1 transport for the fixed CLOB request shapes.
use crate::{Error, Result};
use std::net::{SocketAddrV4, TcpListener, TcpStream};

/// HTTP request with the two headers consumed by the mock.
pub struct Request {
    /// HTTP verb.
    pub method: String,
    /// Request target.
    pub path: String,
    /// POLY-API-KEY header.
    pub credential: Option<String>,
    /// Optional X-Pm-Intent header.
    pub intent: Option<String>,
    /// JSON body bytes.
    pub body: Vec<u8>,
}

/// JSON response.
pub struct Response {
    /// HTTP status code.
    pub status: u16,
    /// Serialized response body.
    pub body: Vec<u8>,
}

/// Bind a listener restricted to 127.0.0.1.
pub fn listen(_addr: SocketAddrV4) -> Result<TcpListener> {
    Err(Error::NotImplemented)
}
/// Read one framed request.
pub fn parse(_stream: &mut TcpStream) -> Result<Request> {
    Err(Error::NotImplemented)
}
/// Write a response after required durability steps.
pub fn write(_stream: &mut TcpStream, _response: &Response) -> Result<()> {
    Err(Error::NotImplemented)
}
