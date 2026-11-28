//! Independent peers exercise funds, record durability and bounded RPC failures.
use super::*;
use balance_rpc::{config, Rpc};

fn gate(state: &Value, expected: &str) {
    assert_eq!(state["balances"]["gate"], expected, "{state}");
}
fn no_secrets(s: &Scenario) {
    let journal = identity_tests::segment(s);
    let canary = "public-provider-secret-canary";
    assert!(!journal
        .windows(canary.len())
        .any(|b| b == canary.as_bytes()));
}
#[test]
fn balance_funds_gate_is_durable_and_cancellation_survives_mismatch() {
    let (s, proxy, clob) = auth_orders::setup(3);
    let (a, b) = (Rpc::new(100), Rpc::new(102));
    let config = config(&s, &a, &b);
    let config = config.to_str().unwrap();
    let first = s.run("reconcile-balances", &[config]);
    gate(&first, "Held");
    assert_eq!(first["available_cash_micros"], 0);
    s.rejects(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
    );
    assert_eq!(s.posts(), 0);
    let second = s.run("reconcile-balances", &[config]);
    gate(&second, "Open");
    assert_eq!(second["available_cash_micros"], 10_000_000);
    let placed = s.run(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
    );
    assert_eq!(placed["available_cash_micros"], 7_800_000);
    for peer in [&a, &b] {
        for call in peer.calls() {
            match call["method"].as_str().unwrap() {
                "eth_chainId" => {}
                "eth_getBlockByNumber" => {
                    assert!(["finalized", "0x64"].contains(&call["params"][0].as_str().unwrap()))
                }
                "eth_call" => {
                    let maker = second["account"]["maker"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("0x");
                    let data = call["params"][0]["data"].as_str().unwrap();
                    assert_eq!(
                        data.get(10..74).unwrap(),
                        format!("{}{}", "0".repeat(24), maker)
                    );
                    assert_eq!(
                        call["params"][1],
                        json!({"blockHash":format!("0x{:064x}",100),"requireCanonical":true})
                    );
                }
                _ => panic!("unexpected RPC"),
            }
        }
        peer.set(json!({"head":103,"cash":9_000_000}));
    }
    let lower = s.run("reconcile-balances", &[config]);
    gate(&lower, "Open");
    assert_eq!(lower["available_cash_micros"], 6_800_000);
    let held = s.run("reconcile-balances", &[config]);
    gate(&held, "Held");
    s.rejects(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(2, "BUY").to_str().unwrap()],
    );
    identity_tests::remove_key(&s);
    let canceled = s.run("cancel-clob", &[clob.to_str().unwrap(), "1"]);
    assert_eq!(canceled["orders"][0]["state"], "Canceled");
    gate(&canceled, "Held");
    assert_eq!(s.posts(), 1);
    no_secrets(&s);
    drop(a);
    drop(b);
    drop(proxy);
    fs::remove_file(config).unwrap();
    fs::remove_file(s.dir.join("api.json")).unwrap();
    assert_eq!(s.run("info", &[]), canceled);
}
#[test]
fn balance_crash_before_record_cannot_qualify_and_after_commit_replays_without_rpc() {
    for point in ["after-balance-read", "after-balance-commit"] {
        let (s, _proxy, _clob) = auth_orders::setup(3);
        let (a, b) = (Rpc::new(100), Rpc::new(102));
        let config = config(&s, &a, &b);
        let config = config.to_str().unwrap();
        let first = s.run("reconcile-balances", &[config]);
        s.kill_at("reconcile-balances", &[config], point);
        assert_eq!(a.calls().len(), 10);
        assert_eq!(b.calls().len(), 10);
        drop(a);
        drop(b);
        fs::remove_file(config).unwrap();
        let recovered = s.run("info", &[]);
        if point == "after-balance-read" {
            assert_eq!(recovered, first);
        } else {
            gate(&recovered, "Open");
            assert_eq!(recovered["available_cash_micros"], 10_000_000);
        }
        assert_eq!(s.run("info", &[]), recovered);
        assert_eq!(s.posts(), 0);
    }
}
#[test]
fn balance_fault_matrix_never_qualifies_one_provider() {
    for (fault, id, expected) in [
        ("wrong_chain", 1, "WrongChain"),
        ("error", 4, "Encoding"),
        ("garbage", 4, "Encoding"),
        ("oversized", 4, "Bound"),
        ("http", 4, "Http"),
        ("oversized", 2, "Bound"),
    ] {
        let (s, _proxy, _clob) = auth_orders::setup(3);
        let (a, b) = (Rpc::new(100), Rpc::new(102));
        b.set(json!({"fail_id":id,"fault":fault}));
        let config = config(&s, &a, &b);
        let state = s.run("reconcile-balances", &[config.to_str().unwrap()]);
        gate(&state, "Held");
        assert_eq!(state["balances"]["rpc_fault"], expected);
        assert_eq!(state["balances"]["last"], Value::Null);
        no_secrets(&s);
    }
    let (s, _proxy, _clob) = auth_orders::setup(3);
    let (a, b) = (Rpc::new(100), Rpc::new(102));
    let config = config(&s, &a, &b);
    let config = config.to_str().unwrap();
    s.run("reconcile-balances", &[config]);
    s.run("reconcile-balances", &[config]);
    b.set(json!({"cash":0}));
    let disagreement = s.run("reconcile-balances", &[config]);
    gate(&disagreement, "Open");
    assert_eq!(disagreement["balances"]["rpc_fault"], "Disagree");
    assert_eq!(disagreement["balances"]["healthy_reads"], 0);
    assert_eq!(disagreement["available_cash_micros"], 10_000_000);
    drop(b);
    let down = s.run("reconcile-balances", &[config]);
    assert_eq!(down["balances"]["rpc_fault"], "Unavailable");
    assert_eq!(down["balances"]["last"], disagreement["balances"]["last"]);
    assert_eq!(s.posts(), 0);
}
#[test]
fn balances_compare_receipts_only_through_sample_block_and_exclude_later_credit() {
    let (s, _proxy, clob) = auth_orders::setup(3);
    let input = s.input(1, "BUY");
    edit(&input, json!({"cash_fee_cap":100_000}));
    let placed = s.run(
        "place-clob",
        &[clob.to_str().unwrap(), input.to_str().unwrap()],
    );
    let reading = identity_tests::configured_reading(
        placed["orders"][0]["hash"].as_str().unwrap(),
        &placed["account"],
    );
    let (ra, rb) = (
        receipt_rpc::Rpc::new(reading.clone()),
        receipt_rpc::Rpc::new(reading),
    );
    let receipts = s.dir.join("receipts.json");
    fs::write(
        &receipts,
        json!({"providers":[ra.endpoint,rb.endpoint]}).to_string(),
    )
    .unwrap();
    let tx = format!("0x{}", "33".repeat(32));
    let booked = s.run("settle", &["1", &tx, receipts.to_str().unwrap()]);
    assert_eq!(booked["cash_micros"], 7_970_000);
    assert_eq!(booked["inventory_micros"], 5_000_000);
    let (a, b) = (Rpc::new(99), Rpc::new(99));
    let config = config(&s, &a, &b);
    let config = config.to_str().unwrap();
    s.run("reconcile-balances", &[config]);
    let old = s.run("reconcile-balances", &[config]);
    gate(&old, "Open");
    assert_eq!(
        old["balances"]["expected"],
        json!({"cash_micros":10_000_000,"share_micros":0})
    );
    assert_eq!(old["available_cash_micros"], 7_970_000);
    assert_eq!(old["available_shares_micros"], 0);
    s.rejects(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(2, "SELL").to_str().unwrap()],
    );
    for p in [&a, &b] {
        p.set(json!({"head":100,"hash":format!("0x{}","44".repeat(32)),"cash":7_970_000,"shares":5_000_000}));
    }
    let current = s.run("reconcile-balances", &[config]);
    gate(&current, "Open");
    assert_eq!(current["available_shares_micros"], 5_000_000);
    assert_eq!(
        current["balances"]["expected"],
        json!({"cash_micros":7_970_000,"share_micros":5_000_000})
    );
    drop(a);
    drop(b);
    drop(ra);
    drop(rb);
    assert_eq!(s.run("info", &[]), current);
    assert_eq!(s.posts(), 1);
}
#[test]
fn normalized_final_entries_cannot_qualify_a_chain_balance() {
    let (s, _proxy, clob) = auth_orders::setup(3);
    s.run(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
    );
    s.import(1, json!({}));
    let (a, b) = (Rpc::new(100), Rpc::new(100));
    for p in [&a, &b] {
        p.set(json!({"cash":7_800_000,"shares":5_000_000}));
    }
    let config = config(&s, &a, &b);
    for _ in 0..2 {
        let state = s.run("reconcile-balances", &[config.to_str().unwrap()]);
        gate(&state, "Held");
        assert_eq!(state["balances"]["fault"], "Unanchored");
        assert_eq!(state["available_cash_micros"], 0);
    }
}
#[test]
fn balance_deadlines_are_bounded_and_slow_independent_providers_run_concurrently() {
    let (a, b) = (Rpc::new(100), Rpc::new(102));
    let reader = pm_venue::BalanceRpc::new(&[a.endpoint.clone(), b.endpoint.clone()]).unwrap();
    let token = pm_types::InstrumentId::from_decimal_str("1234").unwrap();
    for p in [&a, &b] {
        p.set(json!({"delay_ms":900}));
    }
    let start = Instant::now();
    let evidence = reader.read([5; 20], token);
    assert!(matches!(
        pm_venue::verify_balances(&evidence, reader.binding(), [5; 20], token).unwrap(),
        pm_venue::BalanceOutcome::Reading(_)
    ));
    assert!(start.elapsed() < Duration::from_secs(8));
    for p in [&a, &b] {
        p.set(json!({"delay_ms":1900}));
    }
    let start = Instant::now();
    let evidence = reader.read([5; 20], token);
    assert_eq!(
        pm_venue::verify_balances(&evidence, reader.binding(), [5; 20], token).unwrap(),
        pm_venue::BalanceOutcome::Fault(pm_venue::BalanceRpcFault::Deadline)
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    drop(a);
    drop(b);
    let (a, b) = (Rpc::new(100), Rpc::new(102));
    b.set(json!({"fail_id":4,"fault":"timeout"}));
    let reader = pm_venue::BalanceRpc::new(&[a.endpoint.clone(), b.endpoint.clone()]).unwrap();
    let start = Instant::now();
    let evidence = reader.read([5; 20], token);
    assert_eq!(
        pm_venue::verify_balances(&evidence, reader.binding(), [5; 20], token).unwrap(),
        pm_venue::BalanceOutcome::Fault(pm_venue::BalanceRpcFault::Deadline)
    );
    assert!(start.elapsed() < Duration::from_secs(5));
}
