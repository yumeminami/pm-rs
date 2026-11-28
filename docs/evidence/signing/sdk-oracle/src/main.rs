//! Offline official SDK comparison. Only public fixture credentials are used.
//! The unreachable loopback origin and prefilled cache exclude live venue I/O.
use alloy::{
    primitives::{Address, U256},
    signers::{Signer, local::PrivateKeySigner},
    sol_types::{SolStruct, eip712_domain},
};
use polymarket_client_sdk_v2::{
    auth::{Credentials, Uuid},
    clob::{
        Client, Config,
        types::{OrderPayload, OrderType, OrderV2, SignableOrder, SignatureType},
    },
};
use serde_json::{Value, json};
use std::{error::Error, str::FromStr};

async fn check(data: Value, original: bool) -> Result<Vec<Value>, Box<dyn Error>> {
    let key = if original {
        &data["throwaway_material"]["private_key"]
    } else {
        &data["private_key"]
    };
    let signer = PrivateKeySigner::from_str(key.as_str().unwrap())?.with_chain_id(Some(137));
    let mut results = Vec::new();
    for row in data["orders"].as_array().unwrap() {
        if original && row["version"] != 2 {
            continue;
        }
        let fields = &row["fields"];
        let decimal = |key| U256::from_str(fields[key].as_str().unwrap()).unwrap();
        let mut order = OrderV2::default();
        order.salt = decimal("salt");
        order.tokenId = decimal("tokenId");
        order.makerAmount = decimal("makerAmount");
        order.takerAmount = decimal("takerAmount");
        order.timestamp = decimal("timestamp");
        order.maker = fields["maker"].as_str().unwrap().parse()?;
        order.signer = fields["signer"].as_str().unwrap().parse()?;
        order.side = u8::try_from(fields["side"].as_u64().unwrap())?;
        order.signatureType = u8::try_from(fields["signatureType"].as_u64().unwrap())?;
        order.builder = fields["builder"].as_str().unwrap().parse()?;
        order.metadata = fields["metadata"].as_str().unwrap().parse()?;
        let exchange: Address = row[if original {
            "verifying_contract"
        } else {
            "exchange"
        }]
        .as_str()
        .unwrap()
        .parse()?;
        let domain = eip712_domain! {name:"Polymarket CTF Exchange",version:"2",chain_id:137,verifying_contract:exchange,};
        let digest = order.eip712_signing_hash(&domain).to_string();
        assert_eq!(
            digest,
            row[if original { "digest" } else { "order_digest" }],
            "{}",
            row["name"]
        );
        let credentials = Credentials::new(
            Uuid::nil(),
            "public-offline-secret".into(),
            "public-offline-passphrase".into(),
        );
        let client = Client::new("http://127.0.0.1:1", Config::default())?;
        let mut auth = client
            .authentication_builder(&signer)
            .credentials(credentials);
        if order.signatureType == 3 {
            auth = auth
                .signature_type(SignatureType::Poly1271)
                .funder(order.maker);
        }
        let client = auth.authenticate().await?;
        // Client::sign reads this cache and never queries /neg-risk.
        client.set_neg_risk(
            order.tokenId,
            row[if original {
                "verifying_contract"
            } else {
                "exchange"
            }]
            .as_str()
            .unwrap()
            .to_lowercase()
            .starts_with("0xe222"),
        );
        let payload = OrderPayload::new(order, decimal("expiration"));
        let signable = SignableOrder::builder()
            .payload(payload)
            .order_type(OrderType::GTD)
            .post_only(false)
            .defer_exec(false)
            .build();
        let signed = client.sign(&signer, signable).await?;
        let envelope = if decimal("salt") <= U256::from(u64::MAX) {
            Some(serde_json::to_value(&signed)?)
        } else {
            assert!(
                serde_json::to_value(&signed).is_err(),
                "SDK must reject a salt beyond u64"
            );
            None
        };
        let signature = signed.signature.to_string();
        assert_eq!(signature, row["signature"], "{}", row["name"]);
        results.push(json!({"name":row["name"],"order_digest":digest,"signature":signature,"envelope":envelope}));
    }
    Ok(results)
}

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let original: Value =
        serde_json::from_str(include_str!("../../../m0/signing_hmac_vectors.json"))?;
    let wallet: Value = serde_json::from_str(include_str!("../../identity_vectors.json"))?;
    let mut results = runtime.block_on(check(original, true))?;
    results.extend(runtime.block_on(check(wallet, false))?);
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"oracle":"polymarket_client_sdk_v2=0.9.1; public Client::sign API, unmodified registry crate", "network":"unreachable loopback origin; explicit credentials and neg-risk cache", "orders":results})
        )?
    );
    Ok(())
}
