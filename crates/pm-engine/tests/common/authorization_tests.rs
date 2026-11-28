//! Independent HTTP peers, finite spending authority and process interruption.
use super::*;
use balance_rpc::{config, Rpc};

fn setup(kind: u8) -> (Scenario, auth_orders::Proxy, PathBuf, Rpc, Rpc, PathBuf) {
    let (s, proxy, clob) = auth_orders::setup(kind);
    let (a, b) = (Rpc::new(100), Rpc::new(102));
    let config = config(&s, &a, &b);
    for _ in 0..2 {
        s.run("reconcile-balances", &[config.to_str().unwrap()]);
    }
    (s, proxy, clob, a, b, config)
}
fn gate(state: &Value, expected: &str) {
    assert_eq!(state["authorizations"]["gate"], expected, "{state}");
}
fn no_secrets(s: &Scenario, a: &Rpc) {
    let journal = identity_tests::segment(s);
    let mut canaries = vec![
        "public-provider-secret-canary".to_owned(),
        hex::encode([2; 32]),
    ];
    for call in a.calls() {
        if call["method"] == "eth_call" {
            let data = call["params"][0]["data"].as_str().unwrap();
            if data.starts_with("0x1626ba7e") {
                canaries.push(data.get(202..836).unwrap().to_owned());
            }
        }
    }
    for canary in canaries {
        assert!(
            !journal
                .windows(canary.len())
                .any(|b| b == canary.as_bytes()),
            "persisted secret"
        );
    }
}
#[test]
fn authorization_caps_finite_allowance_and_cancel_needs_no_key_or_permission() {
    for kind in [0, 3] {
        let (s, proxy, clob, a, b, config) = setup(kind);
        for peer in [&a, &b] {
            peer.set(json!({"allowance":format!("{:064x}",3_000_000)}));
        }
        let state = s.run("check-authorizations", &[config.to_str().unwrap()]);
        gate(&state, "Checked");
        assert_eq!(state["available_cash_micros"], 3_000_000);
        let placed = s.run(
            "place-clob",
            &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
        );
        assert_eq!(placed["available_cash_micros"], 800_000);
        s.rejects(
            "place-clob",
            &[clob.to_str().unwrap(), s.input(2, "BUY").to_str().unwrap()],
        );
        assert_eq!(s.posts(), 1);
        identity_tests::remove_key(&s);
        s.rejects("check-authorizations", &[config.to_str().unwrap()]);
        gate(&s.run("info", &[]), "Held");
        let canceled = s.run("cancel-clob", &[clob.to_str().unwrap(), "1"]);
        assert_eq!(canceled["orders"][0]["state"], "Canceled");
        gate(&canceled, "Held");
        no_secrets(&s, &a);
        drop(a);
        drop(b);
        drop(proxy);
        fs::remove_file(config).unwrap();
        fs::remove_file(clob).unwrap();
        fs::remove_file(s.dir.join("api.json")).unwrap();
        assert_eq!(s.run("info", &[]), canceled);
    }
}
#[test]
fn authorization_crash_prefixes_never_retain_an_earlier_success() {
    for point in [
        "after-authorization-begin",
        "after-authorization-read",
        "after-authorization-round-commit",
    ] {
        let (s, _proxy, clob, a, b, config) = setup(3);
        s.run("check-authorizations", &[config.to_str().unwrap()]);
        s.kill_at("check-authorizations", &[config.to_str().unwrap()], point);
        drop(a);
        drop(b);
        fs::remove_file(config).unwrap();
        let state = s.run("info", &[]);
        gate(
            &state,
            if point == "after-authorization-round-commit" {
                "Checked"
            } else {
                "Held"
            },
        );
        assert_eq!(s.posts(), 0);
        assert_eq!(s.run("info", &[]), state);
        if point != "after-authorization-round-commit" {
            s.rejects(
                "place-clob",
                &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
            );
            // A rejected placement still records current Tick facts. It may
            // legitimately advance as_of across a wall-clock second boundary.
            gate(&s.run("info", &[]), "Held");
            assert_eq!(s.posts(), 0);
        }
    }
}
#[test]
fn authorization_peer_faults_invalidate_old_success_without_a_send() {
    for (fault, id, expected) in [
        ("wrong_chain", 1, "WrongChain"),
        ("error", 3, "Encoding"),
        ("garbage", 4, "Encoding"),
        ("oversized", 2, "Bound"),
        ("http", 5, "Http"),
    ] {
        let (s, _proxy, clob, a, b, config) = setup(3);
        s.run("check-authorizations", &[config.to_str().unwrap()]);
        b.set(json!({"fail_id":id,"fault":fault}));
        let state = s.run("check-authorizations", &[config.to_str().unwrap()]);
        gate(&state, "Held");
        assert_eq!(state["authorizations"]["state"]["fault"]["Rpc"], expected);
        s.rejects(
            "place-clob",
            &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
        );
        assert_eq!(s.posts(), 0);
        no_secrets(&s, &a);
    }
}
#[test]
fn wallet_rejection_or_missing_approval_cannot_authorize_the_wrong_side() {
    for change in [
        json!({"signature_valid":false}),
        json!({"code":"0x"}),
        json!({"allowance":"0".repeat(64)}),
        json!({"approved":0}),
    ] {
        let (s, _proxy, _clob, a, b, config) = setup(3);
        for peer in [&a, &b] {
            peer.set(change.clone());
        }
        let state = s.run("check-authorizations", &[config.to_str().unwrap()]);
        if change.get("approved").is_some() {
            gate(&state, "Checked");
            assert_eq!(
                state["authorizations"]["state"]["completed"]["reading"]["sell_approved"],
                false
            );
        } else if change.get("allowance").is_some() {
            gate(&state, "Checked");
            assert_eq!(state["available_cash_micros"], 0);
        } else {
            gate(&state, "Held");
            assert_eq!(state["authorizations"]["state"]["fault"], "WalletRejected");
        }
        assert_eq!(s.posts(), 0);
    }
}
#[test]
fn authorization_read_timeout_is_bounded_and_never_refreshes_success() {
    let (s, _proxy, _clob, a, b, config) = setup(3);
    s.run("check-authorizations", &[config.to_str().unwrap()]);
    b.set(json!({"fail_id":3,"fault":"timeout"}));
    let start = Instant::now();
    let state = s.run("check-authorizations", &[config.to_str().unwrap()]);
    assert!(start.elapsed() < Duration::from_secs(10));
    gate(&state, "Held");
    assert_eq!(state["authorizations"]["state"]["fault"]["Rpc"], "Deadline");
    no_secrets(&s, &a);
    // Every individual response is within 3s, but the whole sequential round
    // exceeds 8s. Aborting the round must also cancel its unfinished children.
    for peer in [&a, &b] {
        peer.set(json!({"fail_id":null,"delay_ms":2000}));
    }
    let start = Instant::now();
    let state = s.run("check-authorizations", &[config.to_str().unwrap()]);
    assert!(start.elapsed() < Duration::from_secs(11));
    gate(&state, "Held");
    assert_eq!(state["authorizations"]["state"]["fault"]["Rpc"], "Deadline");
}
