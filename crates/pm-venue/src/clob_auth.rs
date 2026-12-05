//! Retrieve an existing API credential using the account's L1 signature.
use crate::{http, require, ApiCredentials, Error, Result};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use serde::Deserialize;

pub fn derive_clob_credentials(signer: &pm_sign::EoaSigner, seconds: u64) -> Result<Vec<u8>> {
    require(seconds > 0, "CLOB authentication clock")?;
    let address = signer
        .address()
        .map_err(|_| Error::Field("CLOB authentication address"))?;
    let timestamp = seconds.to_string();
    let digest = pm_sign::clob_auth_digest(&address, &timestamp, 0)
        .map_err(|_| Error::Field("CLOB authentication digest"))?;
    let signature = signer
        .sign(&digest)
        .map_err(|_| Error::Field("CLOB authentication signature"))?;
    let endpoint = crate::orders::endpoint("https://clob.polymarket.com")?;
    let request = Request::builder()
        .method("GET")
        .uri("/auth/derive-api-key")
        .header("Host", &endpoint.authority)
        .header("Connection", "close")
        .header("POLY_ADDRESS", format!("0x{}", hex::encode(address)))
        .header("POLY_SIGNATURE", format!("0x{}", hex::encode(signature)))
        .header("POLY_TIMESTAMP", timestamp)
        .header("POLY_NONCE", "0")
        .body(Full::new(Bytes::new()))
        .map_err(|_| Error::Field("CLOB authentication request"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Transport("CLOB authentication runtime"))?;
    let reply = runtime.block_on(http::request(&endpoint, &http::tls()?, request, 4096))?;
    require(
        reply.status == 200,
        "CLOB API credential derivation rejected",
    )?;
    #[derive(Deserialize)]
    struct Key {
        #[serde(rename = "apiKey")]
        key: String,
        secret: String,
        passphrase: String,
    }
    let key: Key = serde_json::from_slice(&reply.body)
        .map_err(|_| Error::Field("CLOB API credential schema"))?;
    let encoded = serde_json::to_vec(
        &serde_json::json!({"api_key":key.key,"api_secret":key.secret,
        "passphrase":key.passphrase,"address":format!("0x{}",hex::encode(address))}),
    )
    .map_err(Error::Json)?;
    ApiCredentials::from_json(&encoded)?;
    Ok(encoded)
}
