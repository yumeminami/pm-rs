//! Public fixtures test semantic evidence, not RPC trustworthiness.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
use super::*;
use crate::AuthorizationRpc;

pub(super) fn fixture(kind: u8, negative: bool) -> (AuthorizationBinding, AuthorizationEvidence) {
    let signer = EoaSigner::new(&[2; 32]).unwrap();
    let context = AuthorizationContext {
        exchange: address(if negative {
            crate::NEG_RISK_EXCHANGE
        } else {
            crate::CTF_EXCHANGE
        })
        .unwrap(),
        maker: if kind == 3 {
            [0xab; 20]
        } else {
            signer.address().unwrap()
        },
        signer: signer.address().unwrap(),
        signature_type: kind,
        wallet_signer: WalletSigner::Owner,
        token: pm_sign::word(&1234u64.to_be_bytes()).unwrap(),
        block: BalanceBlock {
            height: 100,
            hash: [3; 32],
            timestamp: 1_000,
        },
        generation: 1,
    };
    let challenge = AuthorizationChallenge::new(context, &signer).unwrap();
    let binding =
        AuthorizationRpc::new(&["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()])
            .unwrap()
            .binding()
            .clone();
    let mut observations = Vec::new();
    let mut magic = [0; 32];
    magic[..4].copy_from_slice(&[0x16, 0x26, 0xba, 0x7e]);
    for provider in binding.balances.providers {
        for id in context.ids().unwrap() {
            let selected = match id {
                1 => Selected::Chain { chain_id: 137 },
                2 => Selected::Code {
                    length: 1,
                    sha256: pm_codec::sha256(&[0]),
                },
                3 => Selected::Word { word: magic },
                4 | 6 => Selected::Word { word: [0xff; 32] },
                _ => Selected::Word {
                    word: pm_sign::word(&[1]).unwrap(),
                },
            };
            observations.push(Observation {
                provider,
                id,
                proof: Some(Proof {
                    length: 100,
                    sha256: [1; 32],
                }),
                selected,
            });
        }
    }
    (
        binding,
        AuthorizationEvidence {
            challenge: challenge.receipt,
            observations,
            interrupted: None,
        },
    )
}
fn check(b: &AuthorizationBinding, e: &AuthorizationEvidence) -> Result<AuthorizationOutcome> {
    verify_authorizations(e, b, &e.challenge.context)
}
#[test]
fn v3_authorizations_require_the_matching_position_ledger_policy() {
    let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
    let (ctf, mut evidence) = fixture(3, false);
    let rpc = AuthorizationRpc::for_positions(
        &providers,
        WalletSigner::Owner,
        crate::PositionLedger::PositionManager,
    )
    .unwrap();
    let positions = rpc.binding();
    assert_ne!(positions.config_sha256, ctf.config_sha256);
    assert!(check(positions, &evidence).is_err());
    let mut context = evidence.challenge.context;
    context.exchange = address(crate::EXCHANGE_V3).unwrap();
    let challenge =
        AuthorizationChallenge::new(context, &EoaSigner::new(&[2; 32]).unwrap()).unwrap();
    evidence.challenge = challenge.receipt.clone();
    assert!(check(&ctf, &evidence).is_err());
    assert!(matches!(
        check(positions, &evidence).unwrap(),
        AuthorizationOutcome::Reading(_)
    ));
    let wrong = AuthorizationRpc::new(&providers).unwrap().read(&challenge);
    assert!(
        wrong.observations.is_empty(),
        "mismatched ledger must not issue RPC"
    );
}
#[test]
fn session_policy_cannot_reuse_owner_authority_and_signs_the_official_challenge() {
    let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
    let owner = AuthorizationRpc::new(&providers).unwrap();
    let session =
        AuthorizationRpc::for_wallet_signer(&providers, WalletSigner::SessionKey).unwrap();
    assert_eq!(owner.binding().version, 1);
    assert_eq!(session.binding().version, 2);
    assert_eq!(owner.binding().balances, session.binding().balances);
    assert_ne!(
        owner.binding().config_sha256,
        session.binding().config_sha256
    );
    let (_, mut evidence) = fixture(3, false);
    assert!(check(session.binding(), &evidence).is_err());
    let signer = EoaSigner::new(&[3; 32]).unwrap();
    evidence.challenge.context.signer = signer.address().unwrap();
    evidence.challenge.context.wallet_signer = WalletSigner::SessionKey;
    let challenge = AuthorizationChallenge::new(evidence.challenge.context, &signer).unwrap();
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/session_vectors.json"
    ))
    .unwrap();
    let oracle = vectors["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["kind"] == "challenge" && r["exchange"] == crate::CTF_EXCHANGE && r["generation"] == 1
        })
        .unwrap();
    assert_eq!(
        format!("0x{}", hex::encode(challenge.signature)),
        oracle["signature"]
    );
    evidence.challenge = challenge.receipt;
    assert!(check(owner.binding(), &evidence).is_err());
    assert!(matches!(
        check(session.binding(), &evidence).unwrap(),
        AuthorizationOutcome::Reading(_)
    ));
}
fn replace(e: &mut AuthorizationEvidence, id: u64, selected: Selected) {
    for o in &mut e.observations {
        if o.id == id {
            o.selected = selected.clone();
        }
    }
}
#[test]
fn zero_amount_challenges_match_official_python_client_and_never_accept_an_order() {
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/authorization_vectors.json"
    ))
    .unwrap();
    let key: [u8; 32] = crate::receipts::bytes(vectors["private_key"].as_str().unwrap()).unwrap();
    for row in vectors["rows"].as_array().unwrap() {
        let kind = u8::try_from(row["kind"].as_u64().unwrap()).unwrap();
        let (_, mut e) = fixture(
            kind,
            row["exchange"].as_str().unwrap() == crate::NEG_RISK_EXCHANGE,
        );
        e.challenge.context.generation = row["generation"].as_u64().unwrap();
        e.challenge.context.block.hash =
            crate::receipts::bytes(row["block"].as_str().unwrap()).unwrap();
        let c = AuthorizationChallenge::new(e.challenge.context, &EoaSigner::new(&key).unwrap())
            .unwrap();
        assert_eq!(
            format!("0x{}", hex::encode(c.receipt.digest)),
            row["digest"]
        );
        assert_eq!(format!("0x{}", hex::encode(&c.signature)), row["signature"]);
        let o = c.receipt.context.order().unwrap();
        assert_eq!(o.maker_amount, [0; 32]);
        assert_eq!(o.taker_amount, [0; 32]);
        assert!(
            AuthorizationChallenge::new(c.receipt.context, &EoaSigner::new(&[1; 32]).unwrap())
                .is_err()
        );
    }
}
#[test]
fn approvals_are_directional_and_negative_risk_needs_adapter_too() {
    for kind in [0, 3] {
        for negative in [false, true] {
            let (b, mut e) = fixture(kind, negative);
            let AuthorizationOutcome::Reading(r) = check(&b, &e).unwrap() else {
                panic!()
            };
            assert!(r.wallet_valid && r.sell_approved);
            assert_eq!(r.cash_cap(), i64::MAX);
            replace(
                &mut e,
                4,
                Selected::Word {
                    word: pm_sign::word(&5_000_000u64.to_be_bytes()).unwrap(),
                },
            );
            if negative {
                replace(
                    &mut e,
                    6,
                    Selected::Word {
                        word: pm_sign::word(&3_000_000u64.to_be_bytes()).unwrap(),
                    },
                );
            }
            replace(
                &mut e,
                if negative { 7 } else { 5 },
                Selected::Word { word: [0; 32] },
            );
            let AuthorizationOutcome::Reading(r) = check(&b, &e).unwrap() else {
                panic!()
            };
            assert!(r.wallet_valid && !r.sell_approved);
            assert_eq!(r.cash_cap(), if negative { 3_000_000 } else { 5_000_000 });
        }
    }
}
#[test]
fn wallet_rejection_empty_code_and_noncanonical_boolean_never_qualify() {
    let (b, e) = fixture(3, false);
    for (id, selected) in [
        (
            2,
            Selected::Code {
                length: 0,
                sha256: pm_codec::sha256(&[]),
            },
        ),
        (3, Selected::Word { word: [0; 32] }),
    ] {
        let mut x = e.clone();
        replace(&mut x, id, selected);
        assert!(
            matches!(check(&b,&x).unwrap(),AuthorizationOutcome::Reading(r) if !r.wallet_valid)
        );
    }
    for id in [3, 5] {
        let mut x = e.clone();
        replace(&mut x, id, Selected::Word { word: [0xff; 32] });
        assert_eq!(
            check(&b, &x).unwrap(),
            AuthorizationOutcome::Fault(BalanceRpcFault::Encoding)
        );
    }
}
#[test]
fn peer_disagreement_absence_and_wrong_chain_fail_closed() {
    let (b, e) = fixture(3, true);
    for id in 1..=7 {
        let mut x = e.clone();
        x.observations
            .retain(|o| !(o.id == id && o.provider == b.balances.providers[1]));
        assert_eq!(
            check(&b, &x).unwrap(),
            AuthorizationOutcome::Fault(BalanceRpcFault::Unavailable)
        );
    }
    let mut x = e.clone();
    x.observations[3].selected = Selected::Word { word: [0; 32] };
    assert_eq!(
        check(&b, &x).unwrap(),
        AuthorizationOutcome::Fault(BalanceRpcFault::Disagree)
    );
    let mut x = e;
    x.observations[0].selected = Selected::Chain { chain_id: 1 };
    assert_eq!(
        check(&b, &x).unwrap(),
        AuthorizationOutcome::Fault(BalanceRpcFault::WrongChain)
    );
}
#[test]
fn proof_context_provider_and_shape_substitution_are_journal_errors() {
    let (b, e) = fixture(3, true);
    for field in [
        "digest",
        "signature_len",
        "provider",
        "duplicate",
        "proof",
        "kind",
        "code",
    ] {
        let mut x = e.clone();
        match field {
            "digest" => x.challenge.digest = [9; 32],
            "signature_len" => x.challenge.signature_len = 65,
            "provider" => x.observations[0].provider = [9; 32],
            "duplicate" => x.observations.push(x.observations[0].clone()),
            "proof" => x.observations[0].proof = None,
            "kind" => x.observations[0].selected = Selected::Word { word: [0; 32] },
            _ => replace(
                &mut x,
                2,
                Selected::Code {
                    length: 0,
                    sha256: [9; 32],
                },
            ),
        }
        assert!(check(&b, &x).is_err(), "{field}");
    }
    let mut context = e.challenge.context;
    context.generation = 2;
    assert!(verify_authorizations(&e, &b, &context).is_err());
}
