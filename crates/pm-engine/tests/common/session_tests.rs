//! Explicit session mode survives process interruption without owner fallback.
use super::*;
use balance_rpc::{config, Rpc};
use pm_venue::WalletSigner;

#[test]
fn session_identity_cannot_initialize_legacy_transport_or_use_eoa_type() {
    let s = Scenario::with_version(&[], 10_000_000, 5);
    let mut identity = identity_tests::identity(3, pm_venue::CTF_EXCHANGE);
    identity["wallet_signer"] = json!("session_key");
    let path = s.dir.join("identity.json");
    for kind in [3, 0, 1, 2] {
        identity["signature_type"] = json!(kind);
        fs::write(&path, identity.to_string()).unwrap();
        s.rejects(
            "init-account",
            &["10000000", "1234", path.to_str().unwrap()],
        );
        assert!(!s.journal.exists());
    }
    assert_eq!(s.posts(), 0);
}

#[test]
fn session_authorization_failure_holds_placement_but_allows_keyless_cancel() {
    let (s, proxy, clob) = auth_orders::setup_role(3, WalletSigner::SessionKey);
    let (a, b) = (Rpc::new(100), Rpc::new(102));
    for peer in [&a, &b] {
        peer.set(json!({"session":true,"allowance":format!("{:064x}",3_000_000)}));
    }
    let config = config(&s, &a, &b);
    for _ in 0..2 {
        s.run("reconcile-balances", &[config.to_str().unwrap()]);
    }
    let checked = s.run("check-authorizations", &[config.to_str().unwrap()]);
    assert_eq!(checked["authorizations"]["gate"], "Checked");
    assert_eq!(checked["available_cash_micros"], 3_000_000);
    let placed = s.run(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
    );
    assert_eq!(placed["available_cash_micros"], 800_000);
    // A previously valid session can expire or be revoked. The next failed
    // contract check must invalidate the old success, independent of its cause.
    b.set(json!({"signature_valid":false}));
    let failed = s.run("check-authorizations", &[config.to_str().unwrap()]);
    assert_eq!(failed["authorizations"]["gate"], "Held");
    s.rejects(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(2, "BUY").to_str().unwrap()],
    );
    assert_eq!(s.posts(), 1);
    identity_tests::remove_key(&s);
    // Config is not authoritative after initialization, including signer mode.
    fs::write(s.dir.join("identity.json"), "{\"wallet_signer\":\"owner\"}").unwrap();
    s.run("recover-clob", &[clob.to_str().unwrap()]);
    let canceled = s.run("cancel-clob", &[clob.to_str().unwrap(), "1"]);
    assert_eq!(canceled["account"]["wallet_signer"], "session_key");
    assert_eq!(canceled["orders"][0]["state"], "Canceled");
    auth_orders::secrets_absent(&s, &proxy);
    let journal = identity_tests::segment(&s);
    for call in a.calls() {
        if call["id"] == 3 && call["method"] == "eth_call" {
            let data = call["params"][0]["data"].as_str().unwrap();
            for signature in [data.get(202..).unwrap(), data.get(458..1092).unwrap()] {
                assert!(!journal
                    .windows(signature.len())
                    .any(|part| part == signature.as_bytes()));
            }
        }
    }
    drop(a);
    drop(b);
    drop(proxy);
    for path in [config, clob, s.dir.join("api.json")] {
        fs::remove_file(path).unwrap();
    }
    assert_eq!(s.run("info", &[]), canceled);
}

#[test]
fn session_crash_recovery_never_reposts_or_needs_signing_key() {
    for point in [
        "after-prepared-commit",
        "after-http",
        "after-response-commit",
        "after-observation-commit",
    ] {
        let (s, proxy, config) = auth_orders::setup_role(3, WalletSigner::SessionKey);
        s.kill_at(
            "place-clob",
            &[
                config.to_str().unwrap(),
                s.input(1, "BUY").to_str().unwrap(),
            ],
            point,
        );
        identity_tests::remove_key(&s);
        let state = s.run("recover-clob", &[config.to_str().unwrap()]);
        held(
            &state,
            match point {
                "after-prepared-commit" => "UnknownHeld",
                "after-http" => "Live",
                _ => "Ack",
            },
            10_000_000,
            0,
            2_200_000,
        );
        assert_eq!(s.posts(), usize::from(point != "after-prepared-commit"));
        assert_eq!(state["account"]["wallet_signer"], "session_key");
        auth_orders::secrets_absent(&s, &proxy);
        assert_eq!(s.run("info", &[]), state);
    }
}

#[test]
fn interrupted_session_check_cannot_reuse_previous_authority() {
    for point in [
        "after-authorization-begin",
        "after-authorization-read",
        "after-authorization-round-commit",
    ] {
        let (s, _proxy, clob) = auth_orders::setup_role(3, WalletSigner::SessionKey);
        let (a, b) = (Rpc::new(100), Rpc::new(102));
        for peer in [&a, &b] {
            peer.set(json!({"session":true}));
        }
        let config = config(&s, &a, &b);
        for _ in 0..2 {
            s.run("reconcile-balances", &[config.to_str().unwrap()]);
        }
        s.run("check-authorizations", &[config.to_str().unwrap()]);
        s.kill_at("check-authorizations", &[config.to_str().unwrap()], point);
        identity_tests::remove_key(&s);
        drop(a);
        drop(b);
        let state = s.run("info", &[]);
        assert_eq!(
            state["authorizations"]["gate"],
            if point == "after-authorization-round-commit" {
                "Checked"
            } else {
                "Held"
            }
        );
        assert_eq!(s.run("info", &[]), state);
        if point != "after-authorization-round-commit" {
            s.rejects(
                "place-clob",
                &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
            );
        }
        assert_eq!(s.posts(), 0);
    }
}
