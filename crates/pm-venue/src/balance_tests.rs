//! ABI, witness agreement and bounded projection checks with public fixtures.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use serde_json::json;

fn fixture() -> (BalanceBinding, BalanceEvidence) {
    let binding = BalanceRpc::new(&["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()])
        .unwrap()
        .binding;
    let block = BalanceBlock {
        height: 100,
        hash: [3; 32],
        timestamp: 1_000,
    };
    let mut observations = Vec::new();
    for (i, provider) in binding.providers.into_iter().enumerate() {
        let head = if i == 0 {
            block
        } else {
            BalanceBlock {
                height: 102,
                hash: [4; 32],
                timestamp: 1_002,
            }
        };
        for (id, selected) in [
            (1, Selected::Chain { chain_id: 137 }),
            (2, Selected::Block { block: head }),
            (3, Selected::Block { block }),
            (4, Selected::Amount { micros: 10_000_000 }),
            (5, Selected::Amount { micros: 5_000_000 }),
        ] {
            observations.push(Observation {
                provider,
                id,
                proof: Some(ResponseProof {
                    sha256: [1; 32],
                    length: 100,
                }),
                selected,
            });
        }
    }
    (
        binding,
        BalanceEvidence {
            positions: PositionLedger::Ctf,
            maker: [5; 20],
            token: InstrumentId::from_decimal_str("1234").unwrap().bytes(),
            observations,
            interrupted: None,
        },
    )
}
fn check(binding: &BalanceBinding, evidence: &BalanceEvidence) -> Result<BalanceOutcome> {
    verify_balances(
        evidence,
        binding,
        [5; 20],
        InstrumentId::from_decimal_str("1234").unwrap(),
    )
}
#[test]
fn independent_heads_use_lower_canonical_height() {
    let (binding, mut e) = fixture();
    assert_eq!(
        check(&binding, &e).unwrap(),
        BalanceOutcome::Reading(BalanceSample {
            block: BalanceBlock {
                height: 100,
                hash: [3; 32],
                timestamp: 1_000
            },
            cash_micros: 10_000_000,
            share_micros: 5_000_000
        })
    );
    e.observations[7].selected = Selected::Block {
        block: BalanceBlock {
            height: 100,
            hash: [9; 32],
            timestamp: 1_000,
        },
    };
    assert_eq!(
        check(&binding, &e).unwrap(),
        BalanceOutcome::Fault(BalanceRpcFault::Disagree)
    );
}
#[test]
fn wrong_chain_missing_peer_and_balance_disagreement_are_faults() {
    for (index, selected, expected) in [
        (
            0,
            Selected::Chain { chain_id: 1 },
            BalanceRpcFault::WrongChain,
        ),
        (8, Selected::Amount { micros: 0 }, BalanceRpcFault::Disagree),
        (
            6,
            Selected::Fault {
                fault: BalanceRpcFault::Deadline,
            },
            BalanceRpcFault::Deadline,
        ),
    ] {
        let (binding, mut e) = fixture();
        e.observations[index].selected = selected;
        assert_eq!(
            check(&binding, &e).unwrap(),
            BalanceOutcome::Fault(expected)
        );
    }
    let (binding, mut e) = fixture();
    e.observations.truncate(5);
    assert_eq!(
        check(&binding, &e).unwrap(),
        BalanceOutcome::Fault(BalanceRpcFault::Unavailable)
    );
}
#[test]
fn structural_evidence_substitution_rejected() {
    let (binding, e) = fixture();
    let mut changed = e.clone();
    changed.maker = [6; 20];
    assert!(check(&binding, &changed).is_err());
    let mut changed = e.clone();
    changed.observations.push(changed.observations[0].clone());
    assert!(check(&binding, &changed).is_err());
    let mut changed = e.clone();
    changed.observations[0].proof = None;
    assert!(check(&binding, &changed).is_err());
    let mut changed = e.clone();
    changed.observations[0].provider = [9; 32];
    assert!(check(&binding, &changed).is_err());
    let mut changed = e;
    changed.observations[0].selected = Selected::Amount { micros: 137 };
    assert!(check(&binding, &changed).is_err());
}
#[test]
fn fixed_abi_and_canonical_pin() {
    let token = InstrumentId::from_decimal_str("1234").unwrap();
    for (call, to, data) in [
        (
            Call::Cash([5; 20], [3; 32]),
            PUSD_TOKEN,
            format!("0x70a08231{}{}", "0".repeat(24), "05".repeat(20)),
        ),
        (
            Call::Shares([5; 20], token, [3; 32], PositionLedger::Ctf),
            CTF_TOKEN,
            format!(
                "0x00fdd58e{}{}{}04d2",
                "0".repeat(24),
                "05".repeat(20),
                "0".repeat(60)
            ),
        ),
        (
            Call::Shares([5; 20], token, [3; 32], PositionLedger::PositionManager),
            crate::POSITION_MANAGER,
            format!(
                "0x00fdd58e{}{}{}04d2",
                "0".repeat(24),
                "05".repeat(20),
                "0".repeat(60)
            ),
        ),
    ] {
        let value: serde_json::Value = serde_json::from_slice(&call.request().unwrap()).unwrap();
        assert_eq!(value["method"], "eth_call");
        assert_eq!(
            value["params"],
            json!([{"to":to,"data":data},{"blockHash":format!("0x{}","03".repeat(32)),"requireCanonical":true}])
        );
    }
    assert!(BalanceRpc::new(&[
        "https://rpc.example/a".into(),
        "https://rpc.example/b".into()
    ])
    .is_err());
    assert!(BalanceRpc::new(&[
        "http://rpc.example/a".into(),
        "http://other.example/b".into()
    ])
    .is_err());
}
#[test]
fn balance_evidence_cannot_cross_ledgers_or_erase_its_version() {
    let (ctf, mut evidence) = fixture();
    let positions = BalanceRpc::for_positions(
        &["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()],
        PositionLedger::PositionManager,
    )
    .unwrap()
    .binding;
    assert_ne!(ctf.config_sha256, positions.config_sha256);
    assert_eq!(positions.version, 2);
    assert!(check(&positions, &evidence).is_err());
    evidence.positions = PositionLedger::PositionManager;
    assert!(matches!(
        check(&positions, &evidence).unwrap(),
        BalanceOutcome::Reading(_)
    ));
    assert!(check(&ctf, &evidence).is_err());
    let mut wrong = positions.clone();
    wrong.version = 1;
    assert!(wrong.validate().is_err());
    let mut erased = serde_json::to_value(&positions).unwrap();
    erased.as_object_mut().unwrap().remove("positions");
    assert!(serde_json::from_value::<BalanceBinding>(erased)
        .unwrap()
        .validate()
        .is_err());
    assert!(serde_json::to_value(&ctf)
        .unwrap()
        .get("positions")
        .is_none());
}
#[test]
fn unsigned_word_bounds_and_error_projection() {
    let call = Call::Cash([5; 20], [3; 32]);
    let value = |result: &str| {
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":4,"result":result})).unwrap()
    };
    assert_eq!(
        call.select(&value(&format!("0x{:064x}", i64::MAX)))
            .unwrap(),
        Selected::Amount { micros: i64::MAX }
    );
    for result in [
        "0x0".to_owned(),
        format!("0x8{}", "0".repeat(63)),
        format!("0x{:064x}", u64::MAX),
    ] {
        assert!(call.select(&value(&result)).is_err());
    }
    assert!(call
        .select(br#"{"jsonrpc":"2.0","id":4,"error":{"message":"secret-canary"}}"#)
        .is_err());
    assert!(call.select(&vec![b' '; VALUE_LIMIT + 1]).is_err());
    let body=json!({"jsonrpc":"2.0","id":3,"result":{"number":"0x64","hash":format!("0x{}","03".repeat(32)),"timestamp":"0x3e8","unknown_secret":"never-persist"}}).to_string();
    let selected = Call::Canonical(100).select(body.as_bytes()).unwrap();
    assert!(!serde_json::to_string(&selected)
        .unwrap()
        .contains("never-persist"));
}
#[test]
fn archived_public_blocks_exceed_4kb_and_fit_selected_bound() {
    let public: serde_json::Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/receipts/ctf-v2-public-20261128.json"
    ))
    .unwrap();
    for provider in public["evidence"]["readings"].as_array().unwrap() {
        for name in ["canonical", "finalized"] {
            let mut value: serde_json::Value =
                serde_json::from_str(provider[name].as_str().unwrap()).unwrap();
            value["id"] = json!(3);
            let body = value.to_string();
            assert!(body.len() > VALUE_LIMIT && body.len() < BLOCK_LIMIT);
            assert!(Call::Canonical(0).select(body.as_bytes()).is_ok());
        }
    }
}
