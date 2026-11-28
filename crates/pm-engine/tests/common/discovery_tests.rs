//! Account discovery, independent CLOB/RPC peers and process crash recovery.
use super::*;

fn setup() -> (Scenario, Value, String) {
    let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
    let input = s.input(1, "BUY");
    edit(&input, json!({"cash_fee_cap":100_000}));
    s.run("place", &[input.to_str().unwrap()]);
    let progress = s.run("cancel", &["1"]);
    let wallet = format!(
        "0x{}",
        hex::encode(
            pm_sign::EoaSigner::new(&[1; 32])
                .unwrap()
                .address()
                .unwrap()
        )
    );
    (s, progress, wallet)
}
pub(super) fn configs(
    s: &Scenario,
    wallet: &str,
    clob: &clob::Clob,
    a: &receipt_rpc::Rpc,
    b: &receipt_rpc::Rpc,
) -> (PathBuf, PathBuf) {
    let mut credentials = clob::fixture()["credentials"].clone();
    credentials["address"] = json!(wallet);
    let secret = s.dir.join("credentials.json");
    fs::write(&secret, credentials.to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let config = s.dir.join("clob.json");
    fs::write(
        &config,
        json!({"endpoint":clob.endpoint,"credentials_file":"credentials.json"}).to_string(),
    )
    .unwrap();
    let providers = s.dir.join("providers.json");
    fs::write(
        &providers,
        json!({"providers":[a.endpoint,b.endpoint]}).to_string(),
    )
    .unwrap();
    (config, providers)
}
fn two_pages(hash: &str, wallet: &str) -> Vec<(u16, String)> {
    let first = clob::row(hash, wallet, "first", "2.5");
    vec![
        clob::page(vec![first.clone()], "MTAw"),
        clob::page(
            vec![first, clob::row(hash, wallet, "second", "2.5")],
            "LTE=",
        ),
    ]
}
fn peers(hash: &str, wallet: &str) -> (receipt_rpc::Rpc, receipt_rpc::Rpc) {
    let reading = receipt_rpc::reading(hash, wallet);
    (
        receipt_rpc::Rpc::new(reading.clone()),
        receipt_rpc::Rpc::new(reading),
    )
}
fn private_data_absent(s: &Scenario) {
    let segment = fs::read(s.journal.join("seg-00000000000000000001.pmj")).unwrap();
    for field in ["api_key", "api_secret", "passphrase"] {
        let fixture = clob::fixture();
        let secret = fixture["credentials"][field].as_str().unwrap().as_bytes();
        assert!(
            !segment.windows(secret.len()).any(|w| w == secret),
            "{field}"
        );
    }
}

#[test]
fn discovery_pages_and_receipts_survive_kill_and_replay_without_secrets_or_network() {
    for point in [
        "after-discovery-commit",
        "after-discovery-page-commit",
        "after-execution-evidence-commit",
    ] {
        let (s, progress, wallet) = setup();
        let hash = progress["orders"][0]["hash"].as_str().unwrap();
        let server = clob::Clob::new(two_pages(hash, &wallet));
        let (a, b) = peers(hash, &wallet);
        let (config, providers) = configs(&s, &wallet, &server, &a, &b);
        s.kill_at(
            "sync-trades",
            &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
            point,
        );
        drop(server);
        drop(a);
        drop(b);
        fs::remove_file(s.dir.join("credentials.json")).unwrap();
        let restarted = s.run("info", &[]);
        if point == "after-execution-evidence-commit" {
            assert_eq!(restarted["cash_micros"], 7_970_000);
            assert_eq!(restarted["financial_pending"], false);
        } else {
            assert_eq!(restarted["cash_micros"], 10_000_000);
            assert_eq!(restarted["financial_pending"], true);
            assert_eq!(restarted["orders"][0]["held"], 2_300_000);
            s.rejects("execution", &[s.execution(1, json!({})).to_str().unwrap()]);
            s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
        }
        let mut replies = two_pages(hash, &wallet);
        if point == "after-discovery-page-commit" {
            replies.remove(0);
        }
        let server = clob::Clob::new(replies);
        let (a, b) = peers(hash, &wallet);
        let (config, providers) = configs(&s, &wallet, &server, &a, &b);
        let booked = s.run(
            "sync-trades",
            &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
        );
        assert_eq!(
            server.calls().len(),
            if point == "after-discovery-page-commit" {
                1
            } else {
                2
            }
        );
        held(&booked, "Matched", 7_970_000, 5_000_000, 0);
        assert_eq!(booked["orders"][0]["discovered_trades"], 2);
        assert_eq!(booked["financial_pending"], false);
        assert_eq!(booked["alarm"], false);
        assert_eq!(
            a.calls().len(),
            if point == "after-execution-evidence-commit" {
                0
            } else {
                4
            }
        );
        // Re-scan overlapping pages; a known final transaction needs no RPC.
        let server = clob::Clob::new(two_pages(hash, &wallet));
        let (config, providers) = configs(&s, &wallet, &server, &a, &b);
        assert_eq!(
            s.run(
                "sync-trades",
                &["1", config.to_str().unwrap(), providers.to_str().unwrap()]
            ),
            booked
        );
        assert_eq!(s.run("info", &[]), booked);
        assert_eq!(s.posts(), 1);
        private_data_absent(&s);
    }
}

#[test]
fn interrupted_scan_retains_candidates_and_retry_discovers_a_late_transaction() {
    let (s, progress, wallet) = setup();
    let hash = progress["orders"][0]["hash"].as_str().unwrap();
    let mut trade = clob::row(hash, &wallet, "late", "5");
    trade["transaction_hash"] = json!("");
    let server = clob::Clob::new(vec![
        clob::page(vec![trade], "MTAw"),
        (401, clob::fixture().to_string()),
    ]);
    let (a, b) = peers(hash, &wallet);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    s.rejects(
        "sync-trades",
        &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
    );
    let pending = s.run("info", &[]);
    assert_eq!(pending["orders"][0]["discovered_trades"], 1);
    assert_eq!(pending["orders"][0]["discovery_cursor"], "MTAw");
    assert!(pending["orders"][0]["discovery_error"]
        .as_str()
        .unwrap()
        .contains("sha256="));
    assert_eq!(pending["financial_pending"], true);
    assert_eq!(a.calls().len(), 0);
    private_data_absent(&s);
    let server = clob::Clob::new(vec![clob::page(
        vec![clob::row(hash, &wallet, "late", "5")],
        "LTE=",
    )]);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    let booked = s.run(
        "sync-trades",
        &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
    );
    assert!(server.calls()[0].contains("next_cursor=MTAw"));
    assert_eq!(booked["cash_micros"], 7_970_000);
    assert_eq!(booked["financial_pending"], false);
    assert_eq!(booked["orders"][0]["discovery_error"], Value::Null);
}

#[test]
fn conflicting_trade_finality_and_failed_trades_never_release_exposure() {
    for conflict in [false, true] {
        let (s, progress, wallet) = setup();
        let hash = progress["orders"][0]["hash"].as_str().unwrap();
        let mut first = clob::row(hash, &wallet, "trade", "5");
        first["status"] = json!(if conflict { "CONFIRMED" } else { "FAILED" });
        let mut second = first.clone();
        second["status"] = json!("FAILED");
        let replies = if conflict {
            vec![
                clob::page(vec![first], "MTAw"),
                clob::page(vec![second], "LTE="),
            ]
        } else {
            vec![clob::page(vec![first], "LTE=")]
        };
        let server = clob::Clob::new(replies);
        let (a, b) = peers(hash, &wallet);
        let (config, providers) = configs(&s, &wallet, &server, &a, &b);
        let args = ["1", config.to_str().unwrap(), providers.to_str().unwrap()];
        if conflict {
            s.rejects("sync-trades", &args);
        } else {
            s.run("sync-trades", &args);
        }
        let pending = s.run("info", &[]);
        assert_eq!(pending["cash_micros"], 10_000_000);
        assert_eq!(pending["financial_pending"], true);
        assert_eq!(pending["alarm"], conflict);
        assert_eq!(a.calls().len(), 0);
        s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
    }
}

#[test]
fn bounded_round_resumes_large_history_then_rescans_head_and_rejects_cursor_cycles() {
    let (s, progress, wallet) = setup();
    let hash = progress["orders"][0]["hash"].as_str().unwrap();
    let mut pages: Vec<_> = (1..=16)
        .map(|n| clob::page(Vec::new(), &format!("page{n}")))
        .collect();
    pages.push(clob::page(Vec::new(), "LTE="));
    pages.push(clob::page(Vec::new(), "MA=="));
    let server = clob::Clob::new(pages);
    let (a, b) = peers(hash, &wallet);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    let args = ["1", config.to_str().unwrap(), providers.to_str().unwrap()];
    s.rejects("sync-trades", &args);
    assert_eq!(
        s.run("info", &[])["orders"][0]["discovery_cursor"],
        "page16"
    );
    assert_eq!(server.calls().len(), 16);
    s.run("sync-trades", &args);
    assert!(server.calls()[16].contains("next_cursor=page16"));
    assert_eq!(
        s.run("info", &[])["orders"][0]["discovery_cursor"],
        Value::Null
    );
    s.rejects("sync-trades", &args);
    assert!(server.calls()[17].contains("next_cursor=MA%3D%3D"));
    assert_eq!(s.run("info", &[])["financial_pending"], true);
    assert_eq!(a.calls().len(), 0);
}

#[test]
fn late_trade_after_empty_cancellation_reserves_cash_until_actual_receipt_arrives() {
    let s = Scenario::new(&[], 2_300_000);
    let input = s.input(1, "BUY");
    edit(&input, json!({"cash_fee_cap":100_000}));
    s.run("place", &[input.to_str().unwrap()]);
    let canceled = s.run("cancel", &["1"]);
    assert_eq!(canceled["orders"][0]["matched_micros"], 0);
    assert_eq!(canceled["orders"][0]["held"], 0);
    let wallet = format!(
        "0x{}",
        hex::encode(
            pm_sign::EoaSigner::new(&[1; 32])
                .unwrap()
                .address()
                .unwrap()
        )
    );
    let hash = canceled["orders"][0]["hash"].as_str().unwrap();
    let mut trade = clob::row(hash, &wallet, "late", "5");
    trade["transaction_hash"] = Value::Null;
    let server = clob::Clob::new(vec![
        clob::page(vec![trade], "LTE="),
        clob::page(vec![clob::row(hash, &wallet, "late", "5")], "LTE="),
    ]);
    let (a, b) = peers(hash, &wallet);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    let args = ["1", config.to_str().unwrap(), providers.to_str().unwrap()];
    let pending = s.run("sync-trades", &args);
    assert_eq!(pending["orders"][0]["held"], 2_300_000);
    assert_eq!(pending["available_cash_micros"], 0);
    assert_eq!(pending["financial_pending"], true);
    assert_eq!(a.calls().len(), 0);
    let booked = s.run("sync-trades", &args);
    assert_eq!(booked["cash_micros"], 270_000);
    assert_eq!(booked["orders"][0]["held"], 0);
    assert_eq!(booked["alarm"], false);
    assert_eq!(booked["financial_pending"], false);
    assert_eq!(s.run("info", &[]), booked);
}

#[test]
fn unavailable_receipt_is_durable_and_does_not_starve_a_confirmed_transaction() {
    let (s, progress, wallet) = setup();
    let hash = progress["orders"][0]["hash"].as_str().unwrap();
    let mut missing = clob::row(hash, &wallet, "unavailable", "2.5");
    missing["transaction_hash"] = json!(format!("0x{}", "22".repeat(32)));
    let server = clob::Clob::new(vec![clob::page(
        vec![missing, clob::row(hash, &wallet, "settled", "2.5")],
        "LTE=",
    )]);
    let (a, b) = peers(hash, &wallet);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    s.rejects(
        "sync-trades",
        &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
    );
    drop(server);
    drop(a);
    drop(b);
    let booked = s.run("info", &[]);
    assert_eq!(booked["cash_micros"], 7_970_000);
    assert_eq!(booked["inventory_micros"], 5_000_000);
    assert_eq!(booked["financial_pending"], true);
    assert!(booked["orders"][0]["discovery_error"]
        .as_str()
        .unwrap()
        .contains("transaction"));
    assert_eq!(s.run("info", &[]), booked);
}

#[test]
fn receipt_disagreement_books_proven_money_and_holds_the_unresolved_quantity() {
    let (s, progress, wallet) = setup();
    let hash = progress["orders"][0]["hash"].as_str().unwrap();
    let server = clob::Clob::new(vec![clob::page(
        vec![clob::row(hash, &wallet, "too-large", "6")],
        "LTE=",
    )]);
    let (a, b) = peers(hash, &wallet);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    let booked = s.run(
        "sync-trades",
        &["1", config.to_str().unwrap(), providers.to_str().unwrap()],
    );
    assert_eq!(booked["cash_micros"], 7_970_000);
    assert_eq!(booked["inventory_micros"], 5_000_000);
    assert_eq!(booked["orders"][0]["held"], 510_000);
    assert_eq!(booked["alarm"], true);
    assert_eq!(booked["financial_pending"], true);
    drop(server);
    drop(a);
    drop(b);
    assert_eq!(s.run("info", &[]), booked);
    s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
}

#[test]
fn confirmed_trade_can_gain_a_transaction_hash_without_changing_its_identity() {
    let (s, progress, wallet) = setup();
    let hash = progress["orders"][0]["hash"].as_str().unwrap();
    let mut missing = clob::row(hash, &wallet, "confirmed", "5");
    missing["status"] = json!("CONFIRMED");
    missing["transaction_hash"] = Value::Null;
    let mut complete = missing.clone();
    complete["transaction_hash"] = json!(format!("0x{}", "33".repeat(32)));
    let server = clob::Clob::new(vec![
        clob::page(vec![missing.clone()], "LTE="),
        clob::page(vec![complete], "LTE="),
        clob::page(vec![missing], "LTE="),
    ]);
    let (a, b) = peers(hash, &wallet);
    let (config, providers) = configs(&s, &wallet, &server, &a, &b);
    let args = ["1", config.to_str().unwrap(), providers.to_str().unwrap()];
    assert_eq!(s.run("sync-trades", &args)["financial_pending"], true);
    let booked = s.run("sync-trades", &args);
    assert_eq!(booked["financial_pending"], false);
    assert_eq!(booked["alarm"], false);
    assert_eq!(booked["cash_micros"], 7_970_000);
    assert_eq!(s.run("sync-trades", &args), booked);
    assert_eq!(a.calls().len(), 4);
}
