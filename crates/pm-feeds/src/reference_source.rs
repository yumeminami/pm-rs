//! Public reference identity and endpoint admission, without credentials or I/O.
use crate::stream_proxy::Proxy;
use crate::{require, Error, ReferenceParser, ReferenceSymbol, Result};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceConfig {
    pub version: u8,
    pub endpoint: String,
    pub symbols: Vec<ReferenceSymbol>,
    #[serde(default)]
    pub proxy: Option<String>,
}
// Offline identity validation only needs url; network builds use every field.
#[cfg_attr(not(feature = "reference-stream"), allow(dead_code))]
pub(crate) struct Endpoint {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
}
impl Endpoint {
    pub fn new(value: &str) -> Result<Self> {
        require(
            value.len() <= 512 && !value.contains('#'),
            "reference endpoint",
        )?;
        let uri: hyper::Uri = value
            .parse()
            .map_err(|_| Error::Field("reference endpoint"))?;
        let host = uri
            .host()
            .ok_or(Error::Field("reference host"))?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        require(
            !uri.authority()
                .ok_or(Error::Field("reference authority"))?
                .as_str()
                .contains('@')
                && uri.path_and_query().is_some_and(|p| p.as_str() == "/ws"),
            "reference path/userinfo",
        )?;
        let tls = match uri.scheme_str() {
            Some("wss") if host == "ws-live-v2.polymarket.com" => true,
            Some("ws") if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) => false,
            _ => return Err(Error::Field("reference endpoint allowlist")),
        };
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        require(port > 0 && (!tls || port == 443), "reference port")?;
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else if tls {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            url: format!("{}://{authority}/ws", if tls { "wss" } else { "ws" }),
            host,
            port,
            tls,
        })
    }
}
impl ReferenceConfig {
    /// Public identity only: no credentials, credential paths or proxy secrets.
    pub fn binding(&self) -> Result<[u8; 32]> {
        require(self.version == 1, "reference config version")?;
        ReferenceParser::new(&self.symbols).map_err(|_| Error::Field("reference symbols"))?;
        self.proxy.as_deref().map(Proxy::parse).transpose()?;
        let endpoint = Endpoint::new(&self.endpoint)?;
        let mut symbols = self.symbols.clone();
        symbols.sort();
        let bytes =
            serde_json::to_vec(&("polybolt-chainlink-micros-even-v1", endpoint.url, symbols))
                .map_err(|_| Error::Field("reference binding"))?;
        Ok(pm_codec::sha256(&bytes))
    }
}
