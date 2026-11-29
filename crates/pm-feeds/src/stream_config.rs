//! Public source validation is available to offline capture/replay.
use crate::stream_proxy::Proxy;
use crate::{require, BookBinding, Error, Result};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamConfig {
    pub version: u8,
    pub endpoint: String,
    pub condition_id: String,
    #[serde(default)]
    pub proxy: Option<String>,
}
// Offline identity validation only needs url; network builds use every field.
#[cfg_attr(not(feature = "market-stream"), allow(dead_code))]
pub(crate) struct Endpoint {
    pub(crate) url: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: bool,
}
impl Endpoint {
    pub(crate) fn new(value: &str) -> Result<Self> {
        require(
            value.len() <= 512 && !value.contains('#'),
            "stream endpoint",
        )?;
        let uri: hyper::Uri = value.parse().map_err(|_| Error::Field("stream endpoint"))?;
        let host = uri
            .host()
            .ok_or(Error::Field("stream host"))?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        require(
            !uri.authority()
                .ok_or(Error::Field("stream authority"))?
                .as_str()
                .contains('@')
                && uri
                    .path_and_query()
                    .is_some_and(|p| p.as_str() == "/ws/market"),
            "stream endpoint path/userinfo",
        )?;
        let tls = match uri.scheme_str() {
            Some("wss") if host == "ws-subscriptions-clob.polymarket.com" => true,
            Some("ws") if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) => false,
            _ => return Err(Error::Field("stream endpoint allowlist")),
        };
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        require(port > 0 && (!tls || port == 443), "stream port")?;
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else if tls {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            url: format!("{}://{authority}/ws/market", if tls { "wss" } else { "ws" }),
            host,
            port,
            tls,
        })
    }
}
impl StreamConfig {
    pub fn binding(&self, instrument: InstrumentId) -> Result<BookBinding> {
        require(self.version == 1, "stream config version")?;
        let endpoint = Endpoint::new(&self.endpoint)?;
        self.proxy.as_deref().map(Proxy::parse).transpose()?;
        let condition = hex::decode(
            self.condition_id
                .strip_prefix("0x")
                .ok_or(Error::Field("stream condition"))?,
        )
        .map_err(|_| Error::Field("stream condition"))?
        .try_into()
        .map_err(|_| Error::Field("stream condition"))?;
        let binding = BookBinding {
            version: 1,
            provider: pm_codec::sha256(endpoint.url.as_bytes()),
            condition,
            instrument: instrument.bytes(),
        };
        binding.validate()?;
        Ok(binding)
    }
}
