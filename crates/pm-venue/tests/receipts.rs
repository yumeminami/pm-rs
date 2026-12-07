//! Independent Python ABI vectors plus hostile JSON-RPC/receipt mutations.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use pm_types::{InstrumentId, Side};
use pm_venue::{
    verify_receipt, ExpectedReceipt, ReceiptEvidence, CTF_EXCHANGE, ORDER_FILLED_TOPIC,
};
use serde_json::{json, Value};

fn fixture(side: Side) -> (ReceiptEvidence, ExpectedReceipt) {
    let all: Value =
        serde_json::from_str(include_str!("../../../fixtures/ctf_v2_receipts.json")).unwrap();
    assert_eq!(all["topic"], ORDER_FILLED_TOPIC);
    let evidence =
        serde_json::from_value(all[if side == Side::Buy { "buy" } else { "sell" }].clone())
            .unwrap();
    let expected = ExpectedReceipt {
        order_hash: [0x11; 32],
        wallet: [0x22; 20],
        exchange: hex::decode(CTF_EXCHANGE.trim_start_matches("0x"))
            .unwrap()
            .try_into()
            .unwrap(),
        instrument: InstrumentId::from_decimal_str("1234").unwrap(),
        side,
        builder: [0; 32],
        metadata: [0; 32],
    };
    (evidence, expected)
}
fn change(body: &mut String, edit: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_str(body).unwrap();
    edit(&mut value);
    *body = value.to_string();
}
#[test]
fn binary_resolution_requires_the_canonical_event_and_agreement() {
    let (mut proof, _) = fixture(Side::Buy);
    let condition = [9; 32];
    let providers = proof.readings.clone().map(|reading| reading.provider);
    let data = |up: u64, down: u64| format!("0x{:064x}{:064x}{up:064x}{down:064x}", 32, 2);
    for reading in &mut proof.readings {
        change(&mut reading.canonical, |v| {
            v["result"]["timestamp"] = json!("0x64")
        });
        change(&mut reading.receipt, |v| {
            let logs = v["result"]["logs"].as_array_mut().unwrap();
            logs.truncate(1);
            logs[0]["address"] = json!("0x1000008dd9001b968442c1000017eae6e0da00ba");
            logs[0]["topics"] = json!([
                "0xe560c1a2847d4cf2e66de11fe592605556989449f38cc3ab96e2e287daa68caa",
                format!("0x{}", hex::encode(condition)),
            ]);
            logs[0]["data"] = json!(data(0, 1_000_000));
        });
    }
    let verify = |proof: &ReceiptEvidence| {
        pm_venue::verify_binary_resolution(proof, providers, condition, 100)
    };
    let (index, timestamp, payouts) = verify(&proof).unwrap();
    assert_eq!((index, timestamp, payouts), (2, 100, [0, 1_000_000]));
    assert!(pm_venue::verify_binary_resolution(&proof, providers, condition, 101).is_err());
    change(&mut proof.readings[1].receipt, |v| {
        v["result"]["logs"][0]["data"] = json!(data(1_000_000, 0))
    });
    assert!(verify(&proof).is_err());
}
#[test]
fn python_buy_and_sell_vectors_use_actual_amounts_and_one_fee_per_allocation() {
    for side in [Side::Buy, Side::Sell] {
        let (mut proof, expected) = fixture(side);
        change(&mut proof.readings[1].receipt, |v| {
            v["result"]["logs"].as_array_mut().unwrap().reverse()
        });
        let fill = verify_receipt(&proof, &expected).unwrap();
        assert_eq!(
            (
                fill.collateral_micros,
                fill.quantity_micros,
                fill.cash_fee_micros
            ),
            (2_000_000, 5_000_000, 30_000)
        );
        assert_eq!(fill.log_indices, vec![2, 4]);
        assert_eq!(fill.block_number, 100);
    }
}
#[test]
fn v3_reuses_verified_event_abi_but_never_another_exchanges_receipt() {
    for side in [Side::Buy, Side::Sell] {
        let (mut proof, mut expected) = fixture(side);
        for reading in &mut proof.readings {
            change(&mut reading.receipt, |v| {
                for log in v["result"]["logs"].as_array_mut().unwrap() {
                    log["address"] = json!(pm_venue::EXCHANGE_V3);
                }
            });
        }
        assert!(verify_receipt(&proof, &expected).is_err());
        expected.exchange = hex::decode(pm_venue::EXCHANGE_V3.trim_start_matches("0x"))
            .unwrap()
            .try_into()
            .unwrap();
        let actual = verify_receipt(&proof, &expected).unwrap();
        assert_eq!(
            (
                actual.collateral_micros,
                actual.quantity_micros,
                actual.cash_fee_micros
            ),
            (2_000_000, 5_000_000, 30_000)
        );
        change(&mut proof.readings[1].receipt, |v| {
            for log in v["result"]["logs"].as_array_mut().unwrap() {
                log["address"] = json!(CTF_EXCHANGE);
            }
        });
        assert!(verify_receipt(&proof, &expected).is_err());
    }
}
#[test]
fn canonical_finality_and_provider_agreement_are_required() {
    for fault in [
        "chain",
        "unfinalized",
        "fork",
        "null",
        "failed",
        "duplicate-provider",
        "wrong-tx",
        "rpc-error",
        "rpc-id",
    ] {
        let (mut proof, expected) = fixture(Side::Buy);
        match fault {
            "chain" => change(&mut proof.readings[1].chain, |v| v["result"] = json!("0x1")),
            "unfinalized" => change(&mut proof.readings[1].finalized, |v| {
                v["result"]["number"] = json!("0x63")
            }),
            "fork" => change(&mut proof.readings[1].canonical, |v| {
                v["result"]["hash"] = json!(format!("0x{}", "99".repeat(32)))
            }),
            "null" => change(&mut proof.readings[1].receipt, |v| {
                v["result"] = Value::Null
            }),
            "failed" => change(&mut proof.readings[1].receipt, |v| {
                v["result"]["status"] = json!("0x0")
            }),
            "duplicate-provider" => proof.readings[1].provider = proof.readings[0].provider,
            "wrong-tx" => proof.transaction = [0x99; 32],
            "rpc-error" => {
                proof.readings[1].receipt =
                    json!({"jsonrpc":"2.0","id":2,"error":{"code":-32000}}).to_string()
            }
            _ => change(&mut proof.readings[1].receipt, |v| v["id"] = json!(1)),
        }
        assert!(verify_receipt(&proof, &expected).is_err(), "{fault}");
    }
}
#[test]
fn malformed_or_foreign_logs_cannot_supply_money() {
    for fault in [
        "maker",
        "contract",
        "order",
        "side",
        "token",
        "padding",
        "width",
        "removed",
        "duplicate-index",
        "log-block",
        "overflow",
        "fee",
    ] {
        let (mut proof, expected) = fixture(Side::Buy);
        for reading in &mut proof.readings {
            change(&mut reading.receipt, |v| {
                // Restrict to one log so the identity failure cannot hide behind
                // the other valid allocation in the fixture.
                v["result"]["logs"].as_array_mut().unwrap().truncate(1);
                let log = &mut v["result"]["logs"][0];
                match fault {
                    "maker" => {
                        log["topics"][2] =
                            json!(format!("0x{}{}", "00".repeat(12), "77".repeat(20)))
                    }
                    "contract" => log["address"] = json!(format!("0x{}", "77".repeat(20))),
                    "order" => log["topics"][1] = json!(format!("0x{}", "77".repeat(32))),
                    "removed" => log["removed"] = json!(true),
                    "log-block" => log["blockNumber"] = json!("0x65"),
                    "padding" => {
                        log["topics"][2] =
                            json!(format!("0x{}{}", "11".repeat(12), "22".repeat(20)))
                    }
                    "duplicate-index" => {}
                    _ => {
                        let mut data =
                            hex::decode(log["data"].as_str().unwrap().trim_start_matches("0x"))
                                .unwrap();
                        match fault {
                            "side" => data[31] = 2,
                            "token" => data[63] = 0,
                            "width" => {
                                data.pop();
                            }
                            "overflow" => data[64] = 1,
                            "fee" => {
                                data.truncate(128);
                            }
                            _ => {}
                        }
                        log["data"] = json!(format!("0x{}", hex::encode(data)));
                    }
                }
                if fault == "duplicate-index" {
                    let duplicated = log.clone();
                    v["result"]["logs"].as_array_mut().unwrap().push(duplicated);
                }
            });
        }
        assert!(verify_receipt(&proof, &expected).is_err(), "{fault}");
    }
}
#[test]
fn matching_totals_do_not_hide_disagreement_about_individual_allocations() {
    let (mut proof, expected) = fixture(Side::Buy);
    change(&mut proof.readings[1].receipt, |v| {
        let logs = v["result"]["logs"].as_array_mut().unwrap();
        let first = logs[0]["data"].clone();
        logs[0]["data"] = logs[1]["data"].clone();
        logs[1]["data"] = first;
    });
    assert!(verify_receipt(&proof, &expected).is_err());
}

#[test]
fn recorded_public_mainnet_receipt_decodes_the_actual_nonzero_fee() {
    let value: Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/receipts/ctf-v2-public-20261128.json"
    ))
    .unwrap();
    let proof: ReceiptEvidence = serde_json::from_value(value["evidence"].clone()).unwrap();
    let bytes = |field: &str| {
        hex::decode(
            value["expected_order"][field]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
        )
        .unwrap()
    };
    let expected = ExpectedReceipt {
        order_hash: bytes("hash").try_into().unwrap(),
        wallet: bytes("wallet").try_into().unwrap(),
        exchange: hex::decode(CTF_EXCHANGE.trim_start_matches("0x"))
            .unwrap()
            .try_into()
            .unwrap(),
        instrument: InstrumentId::from_decimal_str(
            value["expected_order"]["token"].as_str().unwrap(),
        )
        .unwrap(),
        side: Side::Buy,
        builder: [0; 32],
        metadata: [0; 32],
    };
    let result = verify_receipt(&proof, &expected).unwrap();
    assert_eq!(result.block_number, 98_088_669);
    assert_eq!(result.collateral_micros, 24_999_993);
    assert_eq!(result.quantity_micros, 27_777_770);
    assert_eq!(result.cash_fee_micros, 24_990);
    assert_eq!(result.log_indices, vec![33]);
}
