//! Offline Amoy order preparation and authenticated venue diagnostics.
use crate::{identity, model::Input, require, transport, wire, Error, Result};
use pm_types::{price_on_market_tick, Price, Qty};
use pm_venue::{ApiCredentials, ClobClient, NexRoute, OpenOrdersQuery, NEX_AMOY_CHAIN_ID};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{io::IsTerminal, path::Path};

const PREVIEW_OWNER: &str = "nex-offline-preview";
const CLOB_ORIGIN: &str = "https://clob.polymarket.com";
const OPEN_ORDERS_USAGE: &str =
    "open-orders clob|nex-public|nex-private-link CREDENTIALS.json [QUERY.json]";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestOrder {
    signer: String,
    asset_id: String,
    price: String,
    size: String,
    tick_size: String,
    minimum_size: String,
    max_cash_micros: i64,
    salt: u64,
    timestamp_ms: u64,
    expires_at_s: u64,
}

fn hex_bytes<const N: usize>(value: &str, field: &'static str) -> Result<[u8; N]> {
    let text = value.strip_prefix("0x").ok_or(Error::Invalid(field))?;
    let mut out = [0; N];
    hex::decode_to_slice(text, &mut out).map_err(|_| Error::Invalid(field))?;
    Ok(out)
}

fn route(option: &str) -> Result<NexRoute> {
    match option {
        "public" => Ok(NexRoute::Public),
        "private-link" => Ok(NexRoute::PrivateLink),
        _ => Err(Error::Invalid("Nex route must be public or private-link")),
    }
}

fn prepare(
    spec: TestOrder,
    signer: &pm_sign::EoaSigner,
    credentials: Option<&ApiCredentials>,
) -> Result<Value> {
    let address = hex_bytes(&spec.signer, "Nex signer address")?;
    require(
        signer.address()? == address && credentials.is_none_or(|c| c.address() == address),
        "Nex signer and credential address mismatch",
    )?;
    require(
        !spec.asset_id.starts_with('0')
            && spec.timestamp_ms > 0
            && spec.expires_at_s > spec.timestamp_ms.checked_div(1_000).unwrap_or_default(),
        "Nex asset or order timestamps",
    )?;
    let identity = identity::Identity {
        protocol_version: 3,
        chain_id: NEX_AMOY_CHAIN_ID,
        exchange: hex_bytes(pm_venue::EXCHANGE_V3, "Nex exchange address")?,
        signature_type: 0,
        wallet_signer: pm_venue::WalletSigner::Owner,
        maker: address,
        signer: address,
        builder: [0; 32],
        metadata: [0; 32],
    };
    let input = Input {
        id: spec.salt,
        token: spec.asset_id,
        side: "BUY".into(),
        price: spec.price,
        size: spec.size,
        buy_budget: None,
        order_type: "GTD".into(),
        post_only: true,
        expiration: spec.expires_at_s,
        salt: spec.salt,
        timestamp_ms: spec.timestamp_ms,
        cash_fee_cap: 0,
        share_fee_cap: 0,
    };
    let submission = input.submission()?;
    let intent = submission.intent();
    price_on_market_tick(intent.price(), Price::from_decimal_str(&spec.tick_size)?)?;
    let minimum = Qty::from_decimal_str(&spec.minimum_size)?;
    require(
        intent.signed_shares().micros() >= minimum.micros(),
        "Nex minimum size",
    )?;
    let reservation = match pm_risk::reserve(&intent) {
        pm_risk::RiskDecision::Reserved(reservation) => reservation,
        pm_risk::RiskDecision::Rejected(error) => return Err(error.into()),
    };
    let pm_risk::Hold::Cash(cash) = reservation.held() else {
        return Err(Error::Invalid("Nex requires a cash reservation"));
    };
    require(
        cash.micros() <= spec.max_cash_micros,
        "Nex test order exceeds cash cap",
    )?;
    let owner = credentials.map_or(PREVIEW_OWNER, ApiCredentials::owner);
    let (body, hash, signature_hash) = wire::build_for_nex(&input, &identity, signer, owner)?;
    let prepared = pm_journal::PrivatePrepared::from_submission(
        submission,
        &reservation,
        body,
        hash,
        signature_hash,
    )?;
    let receipt = prepared.receipt();
    // The signed envelope contains the API key and signature. Emit only its receipt.
    Ok(json!({
        "chain_id": NEX_AMOY_CHAIN_ID,
        "exchange": pm_venue::EXCHANGE_V3,
        "signer": format!("0x{}", hex::encode(address)),
        "order_hash": format!("0x{}", hex::encode(receipt.order_hash())),
        "signature_sha256": hex::encode(receipt.sig_sha256()),
        "request_sha256": hex::encode(receipt.request_sha256()),
        "request_bytes": receipt.request_len(),
        "cash_micros": cash.micros(),
        "credential_bound": credentials.is_some(),
    }))
}

fn order_status(route: NexRoute, credential_file: &str, order_id: &str) -> Result<Value> {
    let order_hash = hex_bytes(order_id, "Nex order ID")?;
    let credentials = transport::read_credentials(Path::new(credential_file))?;
    let owner_hash = hex::encode(pm_codec::sha256(credentials.owner().as_bytes()));
    let maker = format!("0x{}", hex::encode(credentials.address()));
    let exchange =
        pm_venue::read_nex_order(route, credentials, order_hash, transport::timestamp()?)?;
    let id = format!("0x{}", hex::encode(order_hash));
    if exchange.status == 404 || exchange.body == b"null" {
        return Ok(json!({"order_id": id, "http_status": exchange.status, "state": "unconfirmed"}));
    }
    require(
        exchange.status != 0,
        "Nex authenticated transport unavailable",
    )?;
    if exchange.status != 200 {
        return Err(pm_venue::Error::NexResponse {
            path: "/data/order",
            status: exchange.status,
        }
        .into());
    }
    require(
        exchange.error.is_none(),
        "Nex order response could not be verified",
    )?;
    let order: Value = serde_json::from_slice(&exchange.body)?;
    require(
        order.get("id").and_then(Value::as_str) == Some(id.as_str())
            && order.get("owner").and_then(Value::as_str) == Some(owner_hash.as_str())
            && order.get("maker_address").and_then(Value::as_str) == Some(maker.as_str()),
        "Nex order identity mismatch",
    )?;
    Ok(json!({"order_id": id, "http_status": exchange.status, "order": order}))
}

fn open_orders(target: &str, credential_file: &str, query_file: Option<&str>) -> Result<String> {
    let route = match target {
        "clob" => None,
        "nex-public" => Some(NexRoute::Public),
        "nex-private-link" => Some(NexRoute::PrivateLink),
        _ => return Err(Error::Invalid(OPEN_ORDERS_USAGE)),
    };
    let query: OpenOrdersQuery = match query_file {
        Some(path) => serde_json::from_slice(&crate::engine::read_input(Path::new(path))?)?,
        None => OpenOrdersQuery::default(),
    };
    let credentials = transport::read_credentials(Path::new(credential_file))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let timestamp = transport::timestamp()?;
    let page = match route {
        Some(route) => runtime.block_on(pm_venue::read_nex_open_orders(
            route,
            &credentials,
            &query,
            timestamp,
        )),
        None => {
            let client = ClobClient::new(CLOB_ORIGIN, credentials)?;
            runtime.block_on(client.open_orders(&query, timestamp))
        }
    };
    runtime.shutdown_background();
    Ok(serde_json::to_string(&page?)?)
}

pub(super) fn run(command: &str, args: &[&str]) -> Result<String> {
    let result = match (command, args) {
        ("nex-check", [connection] | [connection, _]) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let result = runtime.block_on(pm_venue::check_nex(
                route(connection)?,
                args.get(1).copied(),
            ));
            runtime.shutdown_background();
            return Ok(serde_json::to_string(&result?)?);
        }
        ("nex-prepare", [path] | [path, _]) => {
            let spec = serde_json::from_slice(&crate::engine::read_input(Path::new(path))?)?;
            let credentials = args
                .get(1)
                .map(|path| transport::read_credentials(Path::new(path)))
                .transpose()?;
            let stdin = std::io::stdin();
            require(
                !stdin.is_terminal(),
                "Nex signing key requires private piped input",
            )?;
            let signer = identity::read_signer(&mut stdin.lock())?;
            prepare(spec, &signer, credentials.as_ref())?
        }
        ("nex-order-status", [connection, credentials, order_id]) => {
            order_status(route(connection)?, credentials, order_id)?
        }
        ("open-orders", [target, credentials] | [target, credentials, _]) => {
            return open_orders(target, credentials, args.get(2).copied());
        }
        ("open-orders", _) => return Err(Error::Invalid(OPEN_ORDERS_USAGE)),
        ("nex-check", _) => return Err(Error::Invalid("nex-check public|private-link [ASSET_ID]")),
        ("nex-prepare", _) => {
            return Err(Error::Invalid("nex-prepare ORDER.json [CREDENTIALS.json]"))
        }
        _ => {
            return Err(Error::Invalid(
                "nex-order-status public|private-link CREDENTIALS.json ORDER_ID",
            ))
        }
    };
    Ok(serde_json::to_string(&result)?)
}
