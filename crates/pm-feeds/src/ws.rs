//! Shared bounded WebSocket dial only; callers own origin and authentication policy.
//! Never format a peer error or response body into diagnostics.
use crate::stream_proxy::Proxy;
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};
use tokio_tungstenite::{
    tungstenite::{protocol::WebSocketConfig, Error},
    WebSocketStream,
};
pub(super) trait Socket:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send
{
}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Socket for T {}
pub(super) type Connection = WebSocketStream<Box<dyn Socket>>;
pub(super) struct DialError {
    pub code: &'static str,
    // Legacy public-book reconnect behavior is intentionally unchanged.
    #[cfg_attr(not(feature = "reference-stream"), allow(dead_code))]
    pub retry_after_ms: Option<u64>,
    #[cfg_attr(not(feature = "reference-stream"), allow(dead_code))]
    pub fatal: bool,
}

fn fault(code: &'static str) -> DialError {
    DialError {
        code,
        retry_after_ms: None,
        fatal: false,
    }
}
fn handshake(error: Error) -> DialError {
    if let Error::Http(response) = error {
        if [429, 503].contains(&response.status().as_u16()) {
            if let Some(value) = response.headers().get("Retry-After") {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs());
                let seconds = value.to_str().ok().and_then(|value| {
                    value.parse::<u64>().ok().or_else(|| {
                        let at = time::OffsetDateTime::parse(
                            value,
                            &time::format_description::well_known::Rfc2822,
                        )
                        .ok()?
                        .unix_timestamp();
                        Some(u64::try_from(at).ok()?.saturating_sub(now?))
                    })
                });
                return match seconds
                    .filter(|s| *s <= 600)
                    .and_then(|s| s.checked_mul(1000))
                {
                    Some(ms) => DialError {
                        code: "stream-retry-after",
                        retry_after_ms: Some(ms),
                        fatal: false,
                    },
                    None => DialError {
                        code: "stream-retry-after-range",
                        retry_after_ms: None,
                        fatal: true,
                    },
                };
            }
        }
    }
    fault("stream-handshake")
}
pub(super) async fn dial(
    url: &str,
    host: &str,
    port: u16,
    tls: bool,
    proxy: Option<&Proxy>,
    limit: usize,
) -> Result<Connection, DialError> {
    let socket: Box<dyn Socket> = if let Some(proxy) = proxy {
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        Box::new(proxy.connect(&authority).await.map_err(fault)?)
    } else {
        let socket = tokio::net::TcpStream::connect((host, port))
            .await
            .map_err(|_| fault("stream-connect"))?;
        socket
            .set_nodelay(true)
            .map_err(|_| fault("stream-socket"))?;
        Box::new(socket)
    };
    let socket: Box<dyn Socket> = if tls {
        let config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| fault("stream-tls-config"))?
                .with_root_certificates(RootCertStore {
                    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
                })
                .with_no_client_auth();
        let name = ServerName::try_from(host.to_owned()).map_err(|_| fault("stream-tls-name"))?;
        Box::new(
            TlsConnector::from(Arc::new(config))
                .connect(name, socket)
                .await
                .map_err(|_| fault("stream-tls"))?,
        )
    } else {
        socket
    };
    let config = WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(0)
        .max_write_buffer_size(limit.saturating_add(1024))
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let (connection, _) = tokio_tungstenite::client_async_with_config(url, socket, Some(config))
        .await
        .map_err(handshake)?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn retry_after_is_a_minimum_or_an_explicit_unsupported_interval() {
        for (header, minimum, fatal) in [
            ("2", Some(2000), false),
            ("600", Some(600_000), false),
            ("601", None, true),
            ("-1", None, true),
            ("bad", None, true),
            ("Wed, 21 Oct 2015 07:28:00 GMT", Some(0), false),
        ] {
            let response = tokio_tungstenite::tungstenite::http::Response::builder()
                .status(429)
                .header("Retry-After", header)
                .body(None)
                .unwrap();
            let result = handshake(Error::Http(Box::new(response)));
            assert_eq!(result.retry_after_ms, minimum);
            assert_eq!(result.fatal, fatal);
        }
    }
}
