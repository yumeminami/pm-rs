//! Unmodified official SDK V3 outputs, including non-executable challenges.
use super::*;
use pm_venue::{AuthorizationChallenge, AuthorizationContext, BalanceBlock, WalletSigner};

#[test]
fn v3_digests_signatures_and_challenges_match_sdk_and_reject_domain_confusion() {
    let data: Value = serde_json::from_str(include_str!(
        "../../../../docs/evidence/signing/v3_vectors.json"
    ))
    .unwrap();
    assert_eq!(data["rows"].as_array().unwrap().len(), 27);
    for row in data["rows"].as_array().unwrap() {
        let domain = Domain {
            version: 3,
            chain_id: 137,
            exchange: hex_array(row["exchange"].as_str().unwrap()),
        };
        let order = order(&row["fields"]);
        let signer = EoaSigner::new(&hex_array(row["private_key"].as_str().unwrap())).unwrap();
        let authorizer = hex_array(row["authorizer"].as_str().unwrap());
        let role = if row["mode"] == "session" {
            WalletSigner::SessionKey
        } else {
            WalletSigner::Owner
        };
        let signature = role.sign(&domain, &order, &signer).unwrap();
        assert_eq!(
            format!("0x{}", hex::encode(&signature)),
            row["signature"],
            "{}",
            row["name"]
        );
        role.verify(&domain, &order, &signature, &authorizer)
            .unwrap();
        for (actual, key) in [
            (
                pm_sign::domain_separator(&domain).unwrap(),
                "domain_separator",
            ),
            (pm_sign::order_struct_hash(&order).unwrap(), "struct_hash"),
            (
                pm_sign::order_digest(&domain, &order).unwrap(),
                "order_digest",
            ),
        ] {
            assert_eq!(
                actual,
                hex_array(row[key].as_str().unwrap()),
                "{} {key}",
                row["name"]
            );
        }
        for wrong in [
            Domain {
                version: 2,
                ..domain
            },
            Domain {
                exchange: hex_array(pm_venue::CTF_EXCHANGE),
                ..domain
            },
            Domain {
                chain_id: 1,
                ..domain
            },
        ] {
            assert!(role
                .verify(&wrong, &order, &signature, &authorizer)
                .is_err());
        }
        assert!(pm_sign::domain_separator(&Domain {
            version: 4,
            ..domain
        })
        .is_err());
        if row["kind"] == "challenge" {
            let context = AuthorizationContext {
                exchange: domain.exchange,
                maker: order.maker,
                signer: authorizer,
                signature_type: order.signature_type,
                wallet_signer: role,
                token: order.token_id,
                block: serde_json::from_value::<BalanceBlock>(row["block"].clone()).unwrap(),
                generation: row["generation"].as_u64().unwrap(),
            };
            assert_eq!(
                context.digest().unwrap(),
                hex_array(row["order_digest"].as_str().unwrap())
            );
            AuthorizationChallenge::new(context, &signer).unwrap();
        }
    }
}
