//! Python 1.0.2 fixtures are an independent oracle for Rust byte identity.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::as_conversions)]
use base64::Engine;
use pm_sign::{Domain, EoaSigner, Order};
use serde_json::Value;
#[path = "common/session_vectors.rs"]
mod session;
#[path = "common/v3_vectors.rs"]
mod v3;

fn hex_array<const N: usize>(s: &str) -> [u8; N] {
    hex::decode(s.strip_prefix("0x").unwrap_or(s))
        .unwrap()
        .try_into()
        .unwrap()
}
fn number(s: &str) -> [u8; 32] {
    if s == "0" {
        [0; 32]
    } else {
        pm_types::InstrumentId::from_decimal_str(s).unwrap().bytes()
    }
}
fn fixtures() -> Value {
    serde_json::from_str(include_str!(
        "../../../docs/evidence/m0/signing_hmac_vectors.json"
    ))
    .unwrap()
}

fn order(fields: &Value) -> Order {
    let decimal = |key| number(fields[key].as_str().unwrap());
    let bytes = |key| hex_array(fields[key].as_str().unwrap());
    Order {
        salt: decimal("salt"),
        maker: bytes("maker"),
        signer: bytes("signer"),
        token_id: decimal("tokenId"),
        maker_amount: decimal("makerAmount"),
        taker_amount: decimal("takerAmount"),
        side: u8::try_from(fields["side"].as_u64().unwrap()).unwrap(),
        signature_type: u8::try_from(fields["signatureType"].as_u64().unwrap()).unwrap(),
        timestamp: decimal("timestamp"),
        metadata: hex_array(fields["metadata"].as_str().unwrap()),
        builder: hex_array(fields["builder"].as_str().unwrap()),
    }
}

fn wallet_fixtures() -> Value {
    serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/identity_vectors.json"
    ))
    .unwrap()
}

fn sdk_vector(name: &Value) -> Value {
    let data: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/sdk_vectors.json"
    ))
    .unwrap();
    let rows = data["orders"].as_array().unwrap();
    assert_eq!(rows.len(), 16);
    rows.iter()
        .find(|row| &row["name"] == name)
        .unwrap()
        .clone()
}

#[test]
fn full_wallet_signatures_and_both_digests_match_python_for_both_exchanges() {
    let data = wallet_fixtures();
    let signer = EoaSigner::new(&hex_array(data["private_key"].as_str().unwrap())).unwrap();
    let address = hex_array(data["authorizer"].as_str().unwrap());
    assert_eq!(signer.address().unwrap(), address);
    let rows = data["orders"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for row in rows {
        let sdk = sdk_vector(&row["name"]);
        assert_eq!(sdk["signature"], row["signature"]);
        assert_eq!(sdk["order_digest"], row["order_digest"]);
        let order = order(&row["fields"]);
        let domain = Domain {
            version: 2,
            chain_id: 137,
            exchange: hex_array(row["exchange"].as_str().unwrap()),
        };
        for (actual, field) in [
            (
                pm_sign::domain_separator(&domain).unwrap(),
                "domain_separator",
            ),
            (pm_sign::order_struct_hash(&order).unwrap(), "struct_hash"),
            (
                pm_sign::order_digest(&domain, &order).unwrap(),
                "order_digest",
            ),
            (
                pm_sign::poly1271_digest(&domain, &order).unwrap(),
                "wrapped_digest",
            ),
        ] {
            assert_eq!(
                actual,
                hex_array(row[field].as_str().unwrap()),
                "{} {field}",
                row["name"]
            );
        }
        let expected =
            hex::decode(row["signature"].as_str().unwrap().trim_start_matches("0x")).unwrap();
        let signature = signer.sign_poly1271(&domain, &order).unwrap();
        assert_eq!(signature.as_slice(), expected, "{}", row["name"]);
        pm_sign::verify_poly1271(&domain, &order, &signature, &address).unwrap();
        assert!(pm_sign::verify_poly1271(&domain, &order, &signature, &order.maker).is_err());
    }
}

#[test]
fn wallet_verification_binds_every_wrapper_byte_and_account_field() {
    let data = wallet_fixtures();
    let row = &data["orders"][0];
    let domain = Domain {
        version: 2,
        chain_id: 137,
        exchange: hex_array(row["exchange"].as_str().unwrap()),
    };
    let original = order(&row["fields"]);
    let address = hex_array(data["authorizer"].as_str().unwrap());
    let signature =
        hex::decode(row["signature"].as_str().unwrap().trim_start_matches("0x")).unwrap();
    for index in 0..signature.len() {
        let mut corrupt = signature.clone();
        corrupt[index] ^= 1;
        assert!(
            pm_sign::verify_poly1271(&domain, &original, &corrupt, &address).is_err(),
            "byte {index}"
        );
    }
    for length in [0, 64, 65, signature.len() - 1, signature.len() + 1] {
        let mut corrupt = signature.clone();
        corrupt.resize(length, 0);
        assert!(pm_sign::verify_poly1271(&domain, &original, &corrupt, &address).is_err());
    }
    for field in [
        "salt",
        "maker",
        "signer",
        "tokenId",
        "makerAmount",
        "takerAmount",
        "side",
        "signatureType",
        "timestamp",
        "metadata",
        "builder",
    ] {
        let mut fields = row["fields"].clone();
        fields[field] = match field {
            "maker" | "signer" => serde_json::json!(format!("0x{}", "ef".repeat(20))),
            "metadata" | "builder" => serde_json::json!(format!("0x{}", "ef".repeat(32))),
            "side" => serde_json::json!(1),
            "signatureType" => serde_json::json!(0),
            _ => serde_json::json!("10"),
        };
        assert!(
            pm_sign::verify_poly1271(&domain, &order(&fields), &signature, &address).is_err(),
            "{field}"
        );
    }
    for other in [
        Domain {
            version: 2,
            chain_id: 1,
            exchange: domain.exchange,
        },
        Domain {
            version: 2,
            chain_id: 137,
            exchange: [0xee; 20],
        },
    ] {
        assert!(pm_sign::verify_poly1271(&other, &original, &signature, &address).is_err());
    }
    let mut invalid = order(&row["fields"]);
    invalid.signature_type = 0;
    assert!(pm_sign::poly1271_digest(&domain, &invalid).is_err());
    invalid.signature_type = 3;
    invalid.maker = [0; 20];
    invalid.signer = [0; 20];
    assert!(pm_sign::poly1271_digest(&domain, &invalid).is_err());
}

#[test]
fn every_original_v2_digest_and_signature_matches_python() {
    let data = fixtures();
    let signer = EoaSigner::new(&hex_array(
        data["throwaway_material"]["private_key"].as_str().unwrap(),
    ))
    .unwrap();
    assert_eq!(
        signer.address().unwrap(),
        hex_array::<20>(data["throwaway_material"]["address"].as_str().unwrap())
    );
    let mut checked = (0, 0);
    for vector in data["orders"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["version"] == 2)
    {
        let sdk = sdk_vector(&vector["name"]);
        assert_eq!(sdk["signature"], vector["signature"]);
        assert_eq!(sdk["order_digest"], vector["digest"]);
        let fields = &vector["fields"];
        let decimal = |key| number(fields[key].as_str().unwrap());
        let bytes = |key| hex_array(fields[key].as_str().unwrap());
        let order = Order {
            salt: decimal("salt"),
            maker: bytes("maker"),
            signer: bytes("signer"),
            token_id: decimal("tokenId"),
            maker_amount: decimal("makerAmount"),
            taker_amount: decimal("takerAmount"),
            side: u8::try_from(fields["side"].as_u64().unwrap()).unwrap(),
            signature_type: u8::try_from(fields["signatureType"].as_u64().unwrap()).unwrap(),
            timestamp: decimal("timestamp"),
            metadata: hex_array(fields["metadata"].as_str().unwrap()),
            builder: hex_array(fields["builder"].as_str().unwrap()),
        };
        let digest = pm_sign::order_digest(
            &Domain {
                version: 2,
                chain_id: 137,
                exchange: hex_array(vector["verifying_contract"].as_str().unwrap()),
            },
            &order,
        )
        .unwrap();
        assert_eq!(
            digest,
            hex_array::<32>(vector["digest"].as_str().unwrap()),
            "{}",
            vector["name"]
        );
        checked.0 += 1;
        if order.signature_type == 0 {
            let expected = hex_array::<65>(vector["signature"].as_str().unwrap());
            pm_sign::verify_eoa(&digest, &expected, &signer.address().unwrap()).unwrap();
            assert!(pm_sign::verify_eoa(&digest, &expected, &[0; 20]).is_err());
            assert_eq!(
                signer.sign(&digest).unwrap(),
                expected,
                "{}",
                vector["name"]
            );
            checked.1 += 1;
        } else if order.signature_type == 3 {
            let expected = hex::decode(
                vector["signature"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
            )
            .unwrap();
            let domain = Domain {
                version: 2,
                chain_id: 137,
                exchange: hex_array(vector["verifying_contract"].as_str().unwrap()),
            };
            let signature = signer.sign_poly1271(&domain, &order).unwrap();
            assert_eq!(signature.as_slice(), expected);
            pm_sign::verify_poly1271(&domain, &order, &signature, &signer.address().unwrap())
                .unwrap();
            checked.1 += 1;
        }
    }
    assert_eq!(checked, (8, 8));
}

#[test]
fn both_hmac_messages_match_python_exactly() {
    let data = fixtures();
    let b64 = base64::engine::general_purpose::URL_SAFE;
    let key = b64
        .decode(
            data["throwaway_material"]["api_creds"]["api_secret"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    for row in data["l2_headers"].as_array().unwrap() {
        let timestamp = row["timestamp"].as_u64().unwrap().to_string();
        let parts = [
            timestamp.as_bytes(),
            row["method"].as_str().unwrap().as_bytes(),
            row["path"].as_str().unwrap().as_bytes(),
            row["serialized_body"].as_str().unwrap_or("").as_bytes(),
        ];
        assert_eq!(
            b64.encode(pm_sign::hmac(&key, &parts).unwrap()),
            row["headers"]["POLY_SIGNATURE"].as_str().unwrap()
        );
    }
}

#[test]
fn eoa_verification_rejects_noncanonical_and_invalid_material() {
    let digest = hex_array("e581c528f2d1ea9d2706b099c400ca7dd836f049a273e78b3541103d3c57d909");
    let address = hex_array("53401B8A61e03C52c0122a50bcDeBa8092af8Fb1");
    // v2_buy_normal with s replaced by curve_order - s and parity flipped.
    // It recovers the same public key, but our stored envelope requires low-S.
    let high_s = hex_array("48443b5248f79eee02c8a8d48cf8589d0dc69c270cda13f7061792c975e19d6ad9d31cb593b0713aa5f1e40c0b499ff5ea1449c3bd8e47ae95428499893315131b");
    assert!(pm_sign::verify_eoa(&digest, &high_s, &address).is_err());
    let key = hex_array("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141");
    assert!(EoaSigner::new(&key).is_err());
    assert!(EoaSigner::new(&[0; 32]).is_err());
    let signer = EoaSigner::new(&[1; 32]).unwrap();
    let mut signature = signer.sign(&digest).unwrap();
    let address = signer.address().unwrap();
    assert!(pm_sign::verify_eoa(&[0; 32], &signature, &address).is_err());
    for v in [0, 1, 26, 29, 255] {
        signature[64] = v;
        assert!(pm_sign::verify_eoa(&digest, &signature, &address).is_err());
    }
    signature.fill(0);
    signature[64] = 27;
    assert!(pm_sign::verify_eoa(&digest, &signature, &address).is_err());
}
