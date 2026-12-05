//! A valid SDK signature must not authorize an unsupported unsigned envelope.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use serde_json::{json, Value};

fn receipt(body: &[u8], row: &Value, kind: &str, expiry: u64) -> PreparedReceipt {
    let signature =
        hex::decode(row["signature"].as_str().unwrap().trim_start_matches("0x")).unwrap();
    pm_journal::decode_prepared_receipt(format!(
        "private=1\trequest_sha256={}\trequest_len={}\texpiration={expiry}\torder_type={kind}\tintent_id=1\torder_hash={}\tsig_sha256={}",
        hex::encode(pm_codec::sha256(body)), body.len(), row["order_digest"].as_str().unwrap().trim_start_matches("0x"),
        hex::encode(pm_codec::sha256(&signature))
    ).as_bytes()).unwrap()
}

#[test]
fn signed_v3_buy_cannot_change_to_collateral_target_or_mismatched_domain() {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/v3_vectors.json"
    ))
    .unwrap();
    let auth: Value =
        serde_json::from_str(include_str!("../../../fixtures/discovery_auth.json")).unwrap();
    for row in fixtures["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "smoke" && r["fields"]["side"] == 0)
    {
        let f = &row["fields"];
        let mut credentials = auth["credentials"].clone();
        credentials["address"] = row["authorizer"].clone();
        let credentials =
            ApiCredentials::from_json(&serde_json::to_vec(&credentials).unwrap()).unwrap();
        let w = |key| word(f[key].as_str().unwrap()).unwrap();
        let a = |key| fixed(f[key].as_str().unwrap()).unwrap();
        let mut expected = ExpectedSignedOrder {
            post_only: false,
            buy_budget: None,
            order: pm_sign::Order {
                salt: w("salt"),
                maker: a("maker"),
                signer: a("signer"),
                token_id: w("tokenId"),
                maker_amount: w("makerAmount"),
                taker_amount: w("takerAmount"),
                side: 0,
                signature_type: u8::try_from(f["signatureType"].as_u64().unwrap()).unwrap(),
                timestamp: w("timestamp"),
                metadata: fixed(f["metadata"].as_str().unwrap()).unwrap(),
                builder: fixed(f["builder"].as_str().unwrap()).unwrap(),
            },
            domain: pm_sign::Domain {
                version: 3,
                chain_id: 137,
                exchange: fixed(crate::EXCHANGE_V3).unwrap(),
            },
            authorizer: credentials.address(),
            wallet_signer: if row["mode"] == "session" {
                crate::WalletSigner::SessionKey
            } else {
                crate::WalletSigner::Owner
            },
        };
        let mut value = row["envelope"].clone();
        value["postOnly"] = json!(false);
        let bytes = serde_json::to_vec(&value).unwrap();
        let committed = receipt(&bytes, row, "Gtd", 2000000000);
        verify(&bytes, &committed, &expected, &credentials).unwrap();
        expected.domain.version = 2;
        assert!(matches!(
            verify(&bytes, &committed, &expected, &credentials),
            Err(Error::Field("outbound exchange domain"))
        ));
        expected.domain.version = 3;
        value["orderType"] = json!("GTC");
        value["order"]["expiration"] = json!("0");
        let bytes = serde_json::to_vec(&value).unwrap();
        let committed = receipt(&bytes, row, "Gtc", 0);
        verify(&bytes, &committed, &expected, &credentials).unwrap();
        for (kind, tag) in [("FAK", "Fak"), ("FOK", "Fok")] {
            value["orderType"] = json!(kind);
            value["order"]["expiration"] = json!("0");
            let bytes = serde_json::to_vec(&value).unwrap();
            let committed = receipt(&bytes, row, tag, 0);
            // Signature and hash remain valid: order type/expiry are unsigned.
            assert!(matches!(
                verify(&bytes, &committed, &expected, &credentials),
                Err(Error::Field(
                    "ExchangeV3 FAK/FOK BUY requires collateral-budget accounting"
                ))
            ));
        }
    }
}

#[test]
fn explicit_budget_proof_must_match_signed_amounts_and_unsigned_kind() {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/budget_vectors.json"
    ))
    .unwrap();
    let auth: Value =
        serde_json::from_str(include_str!("../../../fixtures/discovery_auth.json")).unwrap();
    for row in fixtures["orders"].as_array().unwrap() {
        let f = &row["fields"];
        let mut credentials = auth["credentials"].clone();
        credentials["address"] = row["authorizer"].clone();
        let credentials =
            ApiCredentials::from_json(&serde_json::to_vec(&credentials).unwrap()).unwrap();
        let w = |key| word(f[key].as_str().unwrap()).unwrap();
        let budget = pm_types::BuyBudget::new(
            pm_types::Micros::new(2_200_000),
            Price::new(4300),
            Price::new(100),
        )
        .unwrap();
        let mut expected = ExpectedSignedOrder {
            post_only: false,
            buy_budget: Some(budget),
            order: pm_sign::Order {
                salt: w("salt"),
                maker: fixed(f["maker"].as_str().unwrap()).unwrap(),
                signer: fixed(f["signer"].as_str().unwrap()).unwrap(),
                token_id: w("tokenId"),
                maker_amount: w("makerAmount"),
                taker_amount: w("takerAmount"),
                side: 0,
                signature_type: u8::try_from(f["signatureType"].as_u64().unwrap()).unwrap(),
                timestamp: w("timestamp"),
                metadata: fixed(f["metadata"].as_str().unwrap()).unwrap(),
                builder: fixed(f["builder"].as_str().unwrap()).unwrap(),
            },
            domain: pm_sign::Domain {
                version: 3,
                chain_id: 137,
                exchange: fixed(crate::EXCHANGE_V3).unwrap(),
            },
            authorizer: credentials.address(),
            wallet_signer: if row["mode"] == "session" {
                crate::WalletSigner::SessionKey
            } else {
                crate::WalletSigner::Owner
            },
        };
        let mut value = row["envelope"].clone();
        value["postOnly"] = json!(false);
        let bytes = serde_json::to_vec(&value).unwrap();
        let tag = if row["kind"] == "FAK" { "Fak" } else { "Fok" };
        let committed = receipt(&bytes, row, tag, 0);
        verify(&bytes, &committed, &expected, &credentials).unwrap();
        expected.buy_budget = None;
        assert!(verify(&bytes, &committed, &expected, &credentials).is_err());
        expected.buy_budget = Some(
            pm_types::BuyBudget::new(
                pm_types::Micros::new(2_210_000),
                Price::new(4300),
                Price::new(100),
            )
            .unwrap(),
        );
        assert!(matches!(
            verify(&bytes, &committed, &expected, &credentials),
            Err(Error::Field("outbound budget amounts"))
        ));
        expected.buy_budget = Some(budget);
        value["orderType"] = json!("GTD");
        value["order"]["expiration"] = json!("2000000000");
        let bytes = serde_json::to_vec(&value).unwrap();
        let committed = receipt(&bytes, row, "Gtd", 2000000000);
        assert!(verify(&bytes, &committed, &expected, &credentials).is_err());
    }
}
