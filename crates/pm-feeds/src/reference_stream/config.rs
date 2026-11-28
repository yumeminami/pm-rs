//! Fixed origins and private credential encoding for the reference reader.
//! Public bindings exclude credential paths, values and proxy configuration.
use crate::stream_proxy::Proxy;
use crate::{require, Error, ReferenceParser, ReferenceSymbol, Result, AUTH_RID};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use zeroize::Zeroizing;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceConfig {
    pub version: u8,
    pub endpoint: String,
    pub symbols: Vec<ReferenceSymbol>,
    #[serde(default)]
    pub proxy: Option<String>,
}
pub(super) struct Endpoint {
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
/// Intentionally neither Debug, Clone nor Serialize. Owned secret buffers zeroize
/// on drop; WebSocket/TLS internal copies cannot be promised to do so.
pub struct ReferenceCredentials {
    api_key: Zeroizing<String>,
    secret: Zeroizing<String>,
    passphrase: Zeroizing<String>,
    chainlink_api_key: Zeroizing<String>,
}
impl ReferenceCredentials {
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Borrowed<'a> {
            api_key: &'a str,
            secret: &'a str,
            passphrase: &'a str,
            chainlink_api_key: &'a str,
        }
        require(bytes.len() <= 4096, "reference credentials bound")?;
        let v: Borrowed<'_> = serde_json::from_slice(bytes)
            .map_err(|_| Error::Field("reference credentials schema"))?;
        for s in [v.api_key, v.secret, v.passphrase, v.chainlink_api_key] {
            require(
                !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| b.is_ascii_graphic()),
                "reference credentials fields",
            )?;
        }
        Ok(Self {
            api_key: Zeroizing::new(v.api_key.to_owned()),
            secret: Zeroizing::new(v.secret.to_owned()),
            passphrase: Zeroizing::new(v.passphrase.to_owned()),
            chainlink_api_key: Zeroizing::new(v.chainlink_api_key.to_owned()),
        })
    }
    pub(super) fn auth(&self) -> Result<Zeroizing<String>> {
        #[derive(Serialize)]
        struct Auth<'a> {
            #[serde(rename = "apiKey")]
            api_key: &'a str,
            secret: &'a str,
            passphrase: &'a str,
        }
        #[derive(Serialize)]
        struct Frame<'a> {
            op: &'a str,
            rid: &'a str,
            auth: Auth<'a>,
            chainlink_api_key: &'a str,
        }
        serde_json::to_string(&Frame {
            op: "auth",
            rid: AUTH_RID,
            auth: Auth {
                api_key: &self.api_key,
                secret: &self.secret,
                passphrase: &self.passphrase,
            },
            chainlink_api_key: &self.chainlink_api_key,
        })
        .map(Zeroizing::new)
        .map_err(|_| Error::Field("reference auth encoding"))
    }
}
