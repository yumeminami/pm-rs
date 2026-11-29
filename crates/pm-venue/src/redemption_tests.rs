//! Independent ABI fixture and hostile evidence must agree before money exists.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use serde_json::{json, Value};

fn fixture() -> (ReceiptEvidence, Vec<InstrumentId>) {
    let value: Value =
        serde_json::from_str(include_str!("../../../fixtures/router_redemption.json")).unwrap();
    (
        serde_json::from_value(value["evidence"].clone()).unwrap(),
        value["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| InstrumentId::from_decimal_str(s.as_str().unwrap()).unwrap())
            .collect(),
    )
}
fn check(evidence: &ReceiptEvidence, ids: &[InstrumentId]) -> Result<ConfirmedRedemption> {
    verify_redemption(
        evidence,
        &ExpectedRedemption {
            wallet: [0x22; 20],
            exchange: bytes(EXCHANGE_V3).unwrap(),
            instruments: ids,
        },
    )
}
fn edit(e: &mut ReceiptEvidence, change: impl Fn(&mut Value)) {
    for reading in &mut e.readings {
        let mut value: Value = serde_json::from_str(&reading.receipt).unwrap();
        change(&mut value["result"]);
        reading.receipt = value.to_string();
    }
}
#[test]
fn exact_fractional_batch_and_log_order() {
    let (mut e, ids) = fixture();
    let before = check(&e, &ids).unwrap();
    assert_eq!(before.cash_micros, 3_666_666);
    assert_eq!(
        before
            .positions
            .iter()
            .map(|r| r.shares_micros)
            .collect::<Vec<_>>(),
        [5_000_000, 3_000_000]
    );
    assert_eq!(before.log_indices, [0, 1, 3, 4, 5, 7]);
    edit(&mut e, |v| v["logs"].as_array_mut().unwrap().reverse());
    assert_eq!(check(&e, &ids).unwrap(), before);
}
#[test]
fn malformed_or_unrelated_movements_never_credit() {
    let (e, ids) = fixture();
    for change in 0..15 {
        let mut bad = e.clone();
        edit(&mut bad, |v| match change {
            0 => v["status"] = json!("0x0"),
            1 => v["logs"][0]["removed"] = json!(true),
            2 => v["logs"][4]["logIndex"] = json!("0x0"),
            3 => v["logs"][3]["topics"][1] = json!(format!("0x{}", "00".repeat(32))),
            4 => v["logs"][3]["topics"][3] = json!(format!("0x{}", "00".repeat(32))),
            5 => v["logs"][0]["topics"][3] = json!(format!("0x{}", "00".repeat(32))),
            6 => {
                v["logs"][1]["topics"][1] =
                    json!(format!("0x{}{}", "00".repeat(12), "55".repeat(20)))
            }
            7 => v["logs"][0]["data"] = json!("0x"),
            8 => v["logs"][3]["data"] = json!(format!("0x{}", "ff".repeat(64))),
            9 => v["logs"][3]["address"] = json!(NEG_RISK),
            10 => {
                v["logs"].as_array_mut().unwrap().remove(1);
            }
            11 => {
                v["logs"].as_array_mut().unwrap().remove(0);
            }
            12 => v["logs"][0]["transactionHash"] = json!(format!("0x{}", "33".repeat(32))),
            13 => {
                v["logs"][0]["topics"][2] =
                    json!(format!("0x{}{}", "ff".repeat(12), "22".repeat(20)))
            }
            _ => v["blockNumber"] = json!("0xc7"),
        });
        assert!(check(&bad, &ids).is_err(), "accepted mutation {change}");
    }
    assert!(check(&e, &ids[..1]).is_err());
    let mut bad = e.clone();
    bad.readings[1].provider = bad.readings[0].provider;
    assert!(check(&bad, &ids).is_err());
    bad = e.clone();
    bad.readings[1].finalized = json!({"jsonrpc":"2.0","id":3,"result":{"number":"0xc7","hash":format!("0x{}", "99".repeat(32))}}).to_string();
    assert!(check(&bad, &ids).is_err());
}
#[test]
fn transfer_batch_offsets_and_zero_payouts() {
    let (mut e, ids) = fixture();
    let expected = check(&e, &ids).unwrap();
    edit(&mut e, |v| {
        let logs = v["logs"].as_array_mut().unwrap();
        logs[0]["topics"][0] = json!(BATCH);
        let data = [
            pm_sign::word(&[64]).unwrap(),
            pm_sign::word(&[160]).unwrap(),
            pm_sign::word(&[2]).unwrap(),
            ids[0].bytes(),
            ids[1].bytes(),
            pm_sign::word(&[2]).unwrap(),
            pm_sign::word(&5_000_000u64.to_be_bytes()).unwrap(),
            pm_sign::word(&3_000_000u64.to_be_bytes()).unwrap(),
        ];
        logs[0]["data"] = json!(format!("0x{}", hex::encode(data.concat())));
        logs.remove(4);
    });
    let batch = check(&e, &ids).unwrap();
    assert_eq!(batch.positions, expected.positions);
    assert_eq!(batch.cash_micros, expected.cash_micros);
    let mut bad = e.clone();
    edit(&mut bad, |v| {
        v["logs"][0]["data"] = json!(format!("{}00", v["logs"][0]["data"].as_str().unwrap()))
    });
    assert!(check(&bad, &ids).is_err());
    edit(&mut e, |v| {
        for log in v["logs"].as_array_mut().unwrap() {
            if log["address"] == PUSD_TOKEN {
                log["data"] = json!(format!("0x{}", "00".repeat(32)));
            }
            if log["topics"][0] == REDEEMED {
                let bytes = log["data"].as_str().unwrap().to_owned();
                log["data"] = json!(format!("{}{}", bytes.get(..66).unwrap(), "00".repeat(32)));
            }
        }
    });
    assert_eq!(check(&e, &ids).unwrap().cash_micros, 0);
}
#[test]
fn negative_risk_module_and_provider_disagreement() {
    let (mut e, mut ids) = fixture();
    for id in &mut ids {
        let mut encoded = id.bytes();
        let old = hex::encode(encoded);
        encoded[0] = 2;
        let new = hex::encode(encoded);
        for reading in &mut e.readings {
            reading.receipt = reading
                .receipt
                .replace(&old, &new)
                .replace(BINARY, NEG_RISK)
                .replace(
                    BINARY.trim_start_matches("0x"),
                    NEG_RISK.trim_start_matches("0x"),
                );
        }
        *id = InstrumentId::new(encoded).unwrap();
    }
    assert_eq!(check(&e, &ids).unwrap().cash_micros, 3_666_666);
    let mut bad = e.clone();
    let mut receipt: Value = serde_json::from_str(&bad.readings[1].receipt).unwrap();
    receipt["result"]["logs"][0]["logIndex"] = json!("0x10");
    bad.readings[1].receipt = receipt.to_string();
    assert!(matches!(
        check(&bad, &ids),
        Err(Error::Field("RPC redemption disagreement"))
    ));
    assert!(verify_redemption(
        &e,
        &ExpectedRedemption {
            wallet: [0x22; 20],
            exchange: bytes(crate::CTF_EXCHANGE).unwrap(),
            instruments: &ids
        }
    )
    .is_err());
}
