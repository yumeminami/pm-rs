//! Shared explicit local CONNECT routing for feeds. TLS remains end-to-end.
use crate::{require, Error, Result};
use http_body_util::Empty;
use hyper::{body::Bytes, Request};
use hyper_util::rt::TokioIo;
use std::net::{IpAddr, SocketAddr};

pub(super) struct Proxy(SocketAddr);
impl Proxy {
    pub(super) fn parse(value: &str) -> Result<Self> {
        require(
            value.len() <= 256 && !value.contains('#'),
            "stream proxy URL",
        )?;
        let uri: hyper::Uri = value
            .parse()
            .map_err(|_| Error::Field("stream proxy URL"))?;
        let address = uri
            .host()
            .ok_or(Error::Field("stream proxy host"))?
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .map_err(|_| Error::Field("stream proxy IP"))?;
        require(
            uri.scheme_str() == Some("http")
                && address.is_loopback()
                && !uri.authority().is_some_and(|a| a.as_str().contains('@'))
                && uri.path_and_query().is_none_or(|p| p.as_str() == "/"),
            "stream proxy allowlist",
        )?;
        // Uri::port_u16() also returns None for an out-of-range explicit port.
        // Only a genuinely absent port may select the default.
        require(
            uri.port_u16().is_some() || uri.authority().is_some_and(|a| a.as_str() == a.host()),
            "stream proxy port",
        )?;
        let port = uri.port_u16().unwrap_or(80);
        require(port > 0, "stream proxy port")?;
        Ok(Self(SocketAddr::new(address, port)))
    }
    pub(super) async fn connect(
        &self,
        authority: &str,
    ) -> std::result::Result<TokioIo<hyper::upgrade::Upgraded>, &'static str> {
        let socket = tokio::net::TcpStream::connect(self.0)
            .await
            .map_err(|_| "stream-proxy-connect")?;
        socket
            .set_nodelay(true)
            .map_err(|_| "stream-proxy-socket")?;
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
            .max_headers(16)
            .max_buf_size(8192)
            .handshake(TokioIo::new(socket))
            .await
            .map_err(|_| "stream-proxy-handshake")?;
        let _driver = Driver(tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        }));
        let request = Request::builder()
            .method("CONNECT")
            .uri(authority)
            .header("Host", authority)
            .body(Empty::<Bytes>::new())
            .map_err(|_| "stream-proxy-request")?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| "stream-proxy-response")?;
        if response.status() != hyper::StatusCode::OK {
            return Err("stream-proxy-refused");
        }
        hyper::upgrade::on(response)
            .await
            .map(TokioIo::new)
            .map_err(|_| "stream-proxy-upgrade")
    }
}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}
