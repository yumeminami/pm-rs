//! Unsigned maker instructions must survive redaction, replay and schema upgrades.
use super::*;

#[test]
fn post_only_changes_request_but_not_eip712_economics_or_signature() {
    let (dir, engine, _) = private_prepared();
    let mut input = engine.account.execution.orders()[&1].input.clone();
    let identity = engine.account.identity;
    let signer = wire::signer().unwrap();
    let ordinary = wire::build_for_owner(&input, &identity, &signer, "test-owner").unwrap();
    let old_json = serde_json::to_value(&input).unwrap();
    assert!(old_json.get("post_only").is_none());
    input.post_only = true;
    let maker = wire::build_for_owner(&input, &identity, &signer, "test-owner").unwrap();
    assert_eq!(ordinary.1, maker.1);
    assert_eq!(ordinary.2, maker.2);
    assert_ne!(pm_codec::sha256(&ordinary.0), pm_codec::sha256(&maker.0));
    let mut expected: serde_json::Value = serde_json::from_slice(&ordinary.0).unwrap();
    expected["postOnly"] = json!(true);
    assert_eq!(
        expected,
        serde_json::from_slice::<serde_json::Value>(&maker.0).unwrap()
    );
    for kind in ["FAK", "FOK"] {
        input.order_type = kind.into();
        input.expiration = 0;
        assert!(input.submission().is_err());
        assert!(wire::build_for_owner(&input, &identity, &signer, "test-owner").is_err());
    }
    drop(engine);
    drop(dir);
    let (_dir, engine, _) = prepared(2);
    let mut input = engine.account.execution.orders()[&1].input.clone();
    input.id = 2;
    input.post_only = true;
    assert!(matches!(
        engine.account.reserve(&input),
        Err(Error::Invalid("post-only requires authenticated account"))
    ));
}

#[test]
fn replay_binds_maker_instruction_even_though_signed_order_hash_is_unchanged() {
    for role in [
        pm_venue::WalletSigner::Owner,
        pm_venue::WalletSigner::SessionKey,
    ] {
        for recorded in [false, true] {
            for committed in [false, true] {
                let (dir, mut engine, _) = private_prepared_with_role(role);
                let mut input = engine.account.execution.orders()[&1].input.clone();
                input.id = 2;
                input.salt = 2;
                input.post_only = committed;
                let reservation = engine.account.reserve(&input).unwrap();
                let (body, hash, sig) = wire::build_for_owner(
                    &input,
                    &engine.account.identity,
                    &wire::signer().unwrap(),
                    "test-owner",
                )
                .unwrap();
                let prepared = pm_journal::PrivatePrepared::from_submission(
                    input.submission().unwrap(),
                    &reservation,
                    body,
                    hash,
                    sig,
                )
                .unwrap();
                input.post_only = recorded;
                append(&mut engine.writer, 1, &input).unwrap();
                append(&mut engine.writer, 2, &input.id).unwrap();
                engine
                    .writer
                    .append_private_prepared(0, 0, prepared, &reservation)
                    .unwrap();
                commit(&mut engine.writer).unwrap();
                drop(engine);
                if recorded != committed {
                    assert!(matches!(
                        Engine::load(&dir.0),
                        Err(Error::Invalid("private Prepared differs from intent"))
                    ));
                } else {
                    let mut replay = Engine::load(&dir.0).unwrap();
                    let order = &replay.account.execution.orders()[&2];
                    assert_eq!(order.input.post_only, committed);
                    assert_eq!(order.state(), pm_oms::OrderState::Unknown);
                    assert_eq!(replay.account.spendable().unwrap().0, 5_600_000);
                    append(&mut replay.writer, 2, &3u64).unwrap();
                    let proof = commit(&mut replay.writer).unwrap();
                    assert!(replay
                        .writer
                        .outbox::<PlaceOrder>()
                        .release(&proof)
                        .unwrap()
                        .is_empty());
                }
            }
        }
    }
}
