//! Exact ABI requests and strict bounded response projection.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use serde_json::json;

#[test]
fn fixed_calldata_uses_maker_selected_exchange_and_canonical_hash() {
    let signer = pm_sign::EoaSigner::new(&[2; 32]).unwrap();
    for (kind, role) in [
        (0, crate::WalletSigner::Owner),
        (3, crate::WalletSigner::Owner),
        (3, crate::WalletSigner::SessionKey),
    ] {
        for exchange in [
            crate::CTF_EXCHANGE,
            crate::NEG_RISK_EXCHANGE,
            crate::EXCHANGE_V3,
        ] {
            let context = crate::AuthorizationContext {
                exchange: address(exchange).unwrap(),
                maker: if kind == 3 {
                    [0xab; 20]
                } else {
                    signer.address().unwrap()
                },
                signer: signer.address().unwrap(),
                signature_type: kind,
                wallet_signer: role,
                token: pm_sign::word(&1234u64.to_be_bytes()).unwrap(),
                block: crate::BalanceBlock {
                    height: 100,
                    hash: [3; 32],
                    timestamp: 1000,
                },
                generation: 1,
            };
            let c = AuthorizationChallenge::new(context, &signer).unwrap();
            if exchange == crate::EXCHANGE_V3 {
                assert!(!context.ids().unwrap().iter().any(|id| *id >= 6));
            }
            for id in context.ids().unwrap() {
                let call = Call::new(id, &c).unwrap();
                let v: serde_json::Value = serde_json::from_slice(&call.body).unwrap();
                assert_eq!(v["id"], id);
                if id == 1 {
                    assert_eq!(v["method"], "eth_chainId");
                    continue;
                }
                assert_eq!(
                    v["params"][1],
                    json!({"blockHash":format!("0x{}","03".repeat(32)),"requireCanonical":true})
                );
                if id == 2 {
                    assert_eq!(v["method"], "eth_getCode");
                    assert_eq!(v["params"][0], format!("0x{}", hex::encode(context.maker)));
                    continue;
                }
                assert_eq!(v["method"], "eth_call");
                let data = hex::decode(
                    v["params"][0]["data"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("0x"),
                )
                .unwrap();
                if id == 3 {
                    assert_eq!(&data[..4], &[0x16, 0x26, 0xba, 0x7e]);
                    assert_eq!(&data[4..36], &c.receipt.digest);
                    assert_eq!(data[67], 64);
                    let length = if role.is_owner() { 317usize } else { 480 };
                    assert_eq!(
                        &data[68..100],
                        &pm_sign::word(&length.to_be_bytes()).unwrap()
                    );
                    assert_eq!(&data[100..100 + length], &c.signature);
                    assert_eq!(
                        &data[100 + length..],
                        if role.is_owner() {
                            &[0, 0, 0][..]
                        } else {
                            &[][..]
                        }
                    );
                    assert_eq!(
                        v["params"][0]["from"],
                        format!("0x{}", hex::encode(context.exchange))
                    );
                    assert_eq!(
                        v["params"][0]["to"],
                        format!("0x{}", hex::encode(context.maker))
                    );
                } else {
                    let cash = matches!(id, 4 | 6);
                    assert_eq!(
                        &data[..4],
                        if cash {
                            &[0xdd, 0x62, 0xed, 0x3e]
                        } else {
                            &[0xe9, 0x85, 0xe9, 0xc5]
                        }
                    );
                    assert_eq!(&data[4..16], &[0; 12]);
                    assert_eq!(&data[16..36], &context.maker);
                    assert_eq!(&data[36..48], &[0; 12]);
                    assert_eq!(
                        &data[48..],
                        &if id >= 6 {
                            address(NEG_RISK_ADAPTER).unwrap()
                        } else {
                            context.exchange
                        }
                    );
                    assert_eq!(
                        v["params"][0]["to"],
                        if cash {
                            PUSD_TOKEN
                        } else if exchange == crate::EXCHANGE_V3 {
                            crate::POSITION_MANAGER
                        } else {
                            crate::CTF_TOKEN
                        }
                    );
                    assert!(v["params"][0].get("from").is_none());
                }
            }
        }
    }
}
#[test]
fn response_selection_rejects_ids_width_and_code_encoding_without_echoing_errors() {
    for (id, result) in [
        (1, json!("0x89")),
        (2, json!("0x")),
        (3, json!(format!("0x{}", "00".repeat(32)))),
    ] {
        let call = Call { id, body: vec![] };
        let body = serde_json::to_vec(
            &json!({"jsonrpc":"2.0","id":id,"result":result,"unknown":"secret-canary"}),
        )
        .unwrap();
        assert!(call.select(&body).is_err());
        let body = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":result})).unwrap();
        let selected = call.select(&body).unwrap();
        assert!(!serde_json::to_string(&selected)
            .unwrap()
            .contains("secret-canary"));
        assert!(call
            .select(
                &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id+1,"result":result})).unwrap()
            )
            .is_err());
    }
    for (id, result) in [(2, "0x1"), (2, "0xGG"), (3, "0x1626ba7e"), (4, "0x1")] {
        let call = Call { id, body: vec![] };
        assert!(call
            .select(&serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":result})).unwrap())
            .is_err());
    }
}
