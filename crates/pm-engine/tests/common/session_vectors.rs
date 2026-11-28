//! The current official SDK is an independent oracle for every envelope byte.
use super::*;
use pm_venue::WalletSigner;

fn data() -> Value {
    serde_json::from_str(include_str!(
        "../../../../docs/evidence/signing/session_vectors.json"
    ))
    .unwrap()
}
#[test]
fn session_signatures_match_official_sdk_for_orders_and_zero_amount_challenges() {
    let data = data();
    let signer = EoaSigner::new(&hex_array(data["private_key"].as_str().unwrap())).unwrap();
    let address = hex_array(data["authorizer"].as_str().unwrap());
    assert_eq!(signer.address().unwrap(), address);
    assert_eq!(data["rows"].as_array().unwrap().len(), 15);
    for row in data["rows"].as_array().unwrap() {
        let order = order(&row["fields"]);
        let domain = Domain {
            version: 2,
            chain_id: 137,
            exchange: hex_array(row["exchange"].as_str().unwrap()),
        };
        let signature = signer.sign_poly1271_session(&domain, &order).unwrap();
        assert_eq!(signature.len(), 480);
        assert_eq!(format!("0x{}", hex::encode(signature)), row["signature"]);
        assert_eq!(
            format!(
                "0x{}",
                hex::encode(signer.sign_poly1271(&domain, &order).unwrap())
            ),
            row["inner_signature"]
        );
        assert_eq!(
            format!(
                "0x{}",
                hex::encode(pm_sign::order_digest(&domain, &order).unwrap())
            ),
            row["order_digest"]
        );
        WalletSigner::SessionKey
            .verify(&domain, &order, &signature, &address)
            .unwrap();
        assert!(WalletSigner::Owner
            .verify(&domain, &order, &signature, &address)
            .is_err());
        let inner = hex::decode(
            row["inner_signature"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
        )
        .unwrap();
        assert!(WalletSigner::SessionKey
            .verify(&domain, &order, &inner, &address)
            .is_err());
    }
}
#[test]
fn every_session_byte_is_bound_and_downgrades_are_rejected() {
    let data = data();
    let row = &data["rows"][0];
    let domain = Domain {
        version: 2,
        chain_id: 137,
        exchange: hex_array(row["exchange"].as_str().unwrap()),
    };
    let order = order(&row["fields"]);
    let authorizer = hex_array(data["authorizer"].as_str().unwrap());
    let signature =
        hex::decode(row["signature"].as_str().unwrap().trim_start_matches("0x")).unwrap();
    for index in 0..signature.len() {
        let mut bad = signature.clone();
        bad[index] ^= 1;
        assert!(
            pm_sign::verify_poly1271_session(&domain, &order, &bad, &authorizer).is_err(),
            "byte {index}"
        );
    }
    for length in [0, 65, 317, 479, 481, 640, 960] {
        let mut bad = signature.clone();
        bad.resize(length, 0);
        assert!(pm_sign::verify_poly1271_session(&domain, &order, &bad, &authorizer).is_err());
    }
    assert!(pm_sign::verify_poly1271_session(&domain, &order, &signature, &order.maker).is_err());
    let owner = EoaSigner::new(&[2; 32]).unwrap().address().unwrap();
    assert!(pm_sign::verify_poly1271_session(&domain, &order, &signature, &owner).is_err());
    let signer = EoaSigner::new(&[3; 32]).unwrap();
    for kind in [0, 1, 2] {
        let mut bad = order;
        bad.signature_type = kind;
        assert!(signer.sign_poly1271_session(&domain, &bad).is_err());
        assert!(WalletSigner::SessionKey.signature_len(kind).is_err());
    }
}
