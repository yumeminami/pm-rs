//! One bounded HTTP exchange per call. Hyper's connection API has no retry or
//! redirect layer. A canceled future drops its socket and aborts the driver.
use crate::{Error, Result};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, Request};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, time::Duration};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<pm_venue::ExchangeEvidence>,
    pub id: u64,
    pub method: String,
    pub status: u16,
    pub body: Vec<u8>,
    pub error: Option<String>,
}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    id: u64,
    body: Vec<u8>,
) -> Result<Reply> {
    request_guarded(addr, method, path, id, body, None)
}
pub fn request_guarded(
    addr: SocketAddr,
    method: &str,
    path: &str,
    id: u64,
    body: Vec<u8>,
    stop: Option<&pm_journal::StopFence>,
) -> Result<Reply> {
    crate::require(
        method != "POST" || stop.is_some(),
        "POST requires stop fence",
    )?;
    if let Some(stop) = stop {
        stop.check()?;
    }
    crate::require(
        addr.ip().is_loopback(),
        "only loopback endpoints are enabled",
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            let socket = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(|e| e.to_string())?;
            let socket = pm_venue::DispatchStream::guarded(socket, None, stop);
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(socket))
                    .await
                    .map_err(|e| e.to_string())?;
            let _driver = Driver(tokio::spawn(async move {
                let _ = connection.await;
            }));
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("Host", addr.to_string())
                .header("Connection", "close")
                .header("Content-Type", "application/json")
                .header("POLY-API-KEY", "pm-mock-test-credential")
                .header("X-Pm-Owner", crate::wire::OWNER)
                .header("X-Pm-Intent", id.to_string())
                .body(Full::new(Bytes::from(body)))
                .map_err(|e| e.to_string())?;
            let response = sender
                .send_request(request)
                .await
                .map_err(|e| e.to_string())?;
            let status = response.status().as_u16();
            let body = Limited::new(response.into_body(), 256 * 1024)
                .collect()
                .await
                .map_err(|e| e.to_string())?
                .to_bytes()
                .to_vec();
            Ok::<_, String>((status, body))
        })
        .await
    });
    let (status, body, error) = match result {
        Ok(Ok((status, body))) => (status, body, None),
        Ok(Err(error)) => (0, Vec::new(), Some(error)),
        Err(_) => (0, Vec::new(), Some("HTTP deadline exceeded".into())),
    };
    Ok(Reply {
        auth: None,
        id,
        method: method.into(),
        status,
        body,
        error,
    })
}

pub fn address(input: &str) -> Result<SocketAddr> {
    let addr: SocketAddr = input
        .parse()
        .map_err(|_| Error::Invalid("expected numeric host:port"))?;
    crate::require(
        addr.ip().is_loopback() && addr.port() != 0,
        "only loopback endpoints are enabled",
    )?;
    Ok(addr)
}
