//! Independent venue processes and SIGKILL at economic boundaries. Assertions
//! use venue attempt counters and explicit balances, not the engine's model.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
const ENGINE: &str = env!("CARGO_BIN_EXE_pm-engine");
#[path = "common/auth_orders.rs"]
mod auth_orders;
#[path = "common/authorization_tests.rs"]
mod authorization_tests;
#[path = "common/balance_rpc.rs"]
mod balance_rpc;
#[path = "common/balance_tests.rs"]
mod balance_tests;
#[path = "common/clob.rs"]
mod clob;
#[path = "common/clock_tests.rs"]
mod clock_tests;
#[path = "common/discovery_tests.rs"]
mod discovery_tests;
#[path = "common/identity_tests.rs"]
mod identity_tests;
#[path = "common/market_tests.rs"]
mod market_tests;
#[path = "common/rpc.rs"]
mod receipt_rpc;
#[path = "common/runtime_tests.rs"]
mod runtime_tests;
#[path = "common/session_tests.rs"]
mod session_tests;

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Scenario {
    dir: PathBuf,
    journal: PathBuf,
    venue: Process,
    addr: String,
    credential_directory: Option<PathBuf>,
}
impl Drop for Scenario {
    fn drop(&mut self) {
        let _ = self.venue.0.kill();
        let _ = self.venue.0.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn line(process: &mut Process) -> String {
    let stdout = process.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let _ = BufReader::new(stdout).read_line(&mut text);
        let _ = tx.send(text);
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("child startup/checkpoint deadline")
        .trim()
        .into()
}
impl Scenario {
    fn new(flags: &[&str], cash: i64) -> Self {
        Self::with_version(flags, cash, 2)
    }
    fn with_version(flags: &[&str], cash: i64, version: u8) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "pm-engine-process-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let mut command = Command::new(Path::new(ENGINE).with_file_name("pm-mock-exchange"));
        command
            .args(["--bind", "127.0.0.1:0", "--state"])
            .arg(dir.join("venue-state"))
            .arg("--log")
            .arg(dir.join("venue-log"))
            .arg("--init")
            .args(flags)
            .stdout(Stdio::piped());
        let mut venue = Process(command.spawn().unwrap());
        let addr = line(&mut venue);
        assert!(addr.starts_with("127.0.0.1:"), "{addr}");
        let journal = dir.join("journal");
        if version == 1 {
            fs::create_dir(&journal).unwrap();
            let (mut writer, _) =
                pm_journal::Writer::open_live(&journal, 1, pm_journal::LiveBound::Fresh).unwrap();
            let opening = format!(
                "engine_json={}",
                json!({"version":1,"cash":cash,"token":"1234","tick":"0.01"})
            );
            writer.append(515, 0, 0, opening.as_bytes()).unwrap();
            writer.commit().unwrap();
        } else if version == 2 {
            let output = Command::new(ENGINE)
                .arg("init")
                .arg(&journal)
                .arg(cash.to_string())
                .arg("1234")
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output);
        }
        Self {
            dir,
            journal,
            venue,
            addr,
            credential_directory: None,
        }
    }
    fn input(&self, id: u64, side: &str) -> PathBuf {
        let file = self.dir.join(format!("intent-{id}.json"));
        fs::write(&file, json!({"id":id,"token":"1234","side":side,"price":"0.44","size":"5","order_type":"GTD","expiration":2000000000,"salt":id,"timestamp_ms":1700000000000u64}).to_string()).unwrap();
        file
    }
    fn execution(&self, id: u64, changes: Value) -> PathBuf {
        let state = self.run("info", &[]);
        let order = state["orders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == id)
            .unwrap();
        let file = self.dir.join(format!("execution-{id}.json"));
        fs::write(
            &file,
            json!({
                "id":id,"order_hash":order["hash"],"trade_id":format!("trade-{id}"),
                "token":"1234","side":"BUY","collateral_micros":2_200_000,
                "quantity_micros":5_000_000,"cash_fee_micros":0,"share_fee_micros":0,
                "status":"final","source":"direct","evidence_id":"fixture-receipt-1"
            })
            .to_string(),
        )
        .unwrap();
        edit(&file, changes);
        file
    }
    fn import(&self, id: u64, changes: Value) -> Value {
        self.run(
            "execution",
            &[self.execution(id, changes).to_str().unwrap()],
        )
    }
    fn rejects(&self, action: &str, extra: &[&str]) {
        assert!(!self
            .command(action, extra)
            .output()
            .unwrap()
            .status
            .success());
    }
    fn command(&self, action: &str, extra: &[&str]) -> Command {
        let mut c = Command::new(ENGINE);
        c.env_remove("CREDENTIALS_DIRECTORY");
        if let Some(directory) = &self.credential_directory {
            c.env("CREDENTIALS_DIRECTORY", directory);
        }
        c.arg(action).arg(&self.journal);
        if matches!(action, "place" | "recover" | "cancel") {
            c.arg(&self.addr);
        }
        c.args(extra);
        c
    }
    fn run(&self, action: &str, extra: &[&str]) -> Value {
        let output = self.command(action, extra).output().unwrap();
        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
    fn place(&self, id: u64, side: &str) -> Value {
        self.run("place", &[self.input(id, side).to_str().unwrap()])
    }
    fn kill_at(&self, action: &str, extra: &[&str], point: &str) {
        let mut child = Process(
            self.command(action, extra)
                .env("PM_ENGINE_PAUSE_AT", point)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        assert_eq!(line(&mut child), format!("CHECKPOINT {point}"));
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
    }
    fn posts(&self) -> usize {
        fs::read_to_string(self.dir.join("venue-log"))
            .unwrap_or_default()
            .lines()
            .filter(|s| s.starts_with("ATTEMPT\tPOST\t/order\t"))
            .count()
    }
}
fn edit(file: &Path, changes: Value) {
    let mut value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    fs::write(file, value.to_string()).unwrap();
}
fn held(value: &Value, state: &str, cash: i64, inventory: i64, hold: i64) {
    assert_eq!(value["orders"][0]["state"], state);
    assert_eq!(value["cash_micros"], cash);
    assert_eq!(value["inventory_micros"], inventory);
    assert_eq!(value["orders"][0]["held"], hold);
}

#[test]
fn independent_peers_wait_for_delayed_fragmented_requests() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };
    fn exchange(endpoint: &str, request: &[u8]) -> String {
        let addr = endpoint
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        // Accept before any byte is available, then split the request. BSD
        // sockets inherit listener nonblocking mode unless explicitly reset.
        thread::sleep(Duration::from_millis(50));
        let (head, tail) = request.split_at(request.len() / 2);
        stream.write_all(head).unwrap();
        thread::sleep(Duration::from_millis(50));
        stream.write_all(tail).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    }
    let server = clob::Clob::new(vec![(200, "clob-fragments".into())]);
    let reply = exchange(
        &server.endpoint,
        b"GET /data/trades HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(reply.ends_with("clob-fragments"));
    assert_eq!(server.calls().len(), 1);
    assert!(server.calls()[0].ends_with("\r\n\r\n"));
    let rpc = receipt_rpc::Rpc::new(json!({"chain":"rpc-fragments"}));
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}"#;
    let reply=exchange(&rpc.endpoint,format!("POST /rpc HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes());
    assert!(reply.ends_with("rpc-fragments"));
    assert_eq!(rpc.calls().len(), 1);
}

#[test]
fn aggregate_risk_and_duplicate_intents_do_not_reach_venue() {
    let s = Scenario::new(&[], 3_000_000);
    held(&s.place(1, "BUY"), "Ack", 3_000_000, 0, 2_200_000);
    for (id, side) in [(1, "BUY"), (2, "BUY"), (3, "SELL")] {
        assert!(!s
            .command("place", &[s.input(id, side).to_str().unwrap()])
            .output()
            .unwrap()
            .status
            .success());
    }
    assert_eq!(s.posts(), 1);
    assert_eq!(s.run("info", &[])["available_cash_micros"], 800_000);
}

#[test]
fn fills_win_over_cancel_and_replay_does_not_book_twice() {
    let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
    s.place(1, "BUY");
    let progress = s.run("cancel", &["1"]);
    held(&progress, "Matched", 10_000_000, 0, 2_200_000);
    assert_eq!(progress["financial_pending"], true);
    s.rejects("place", &[s.input(2, "SELL").to_str().unwrap()]);
    let bought = s.import(1, json!({}));
    held(&bought, "Matched", 7_800_000, 5_000_000, 0);
    assert_eq!(bought["financial_pending"], false);
    assert_eq!(s.import(1, json!({})), bought);
    assert_eq!(s.run("recover", &[]), bought);
    assert_eq!(s.run("info", &[]), bought);
    s.place(2, "SELL");
    s.run("cancel", &["2"]);
    let flat = s.import(2, json!({"side":"SELL"}));
    assert_eq!(flat["cash_micros"], 10_000_000);
    assert_eq!(flat["inventory_micros"], 0);
    assert_eq!(s.run("recover", &[]), flat);
    assert_eq!(s.posts(), 2);
}

#[test]
fn partial_cancel_books_only_filled_quantity_and_releases_remainder() {
    let s = Scenario::new(
        &["--fill-during-cancel-partial", "--drop-reply"],
        10_000_000,
    );
    s.place(1, "BUY");
    s.run("recover", &[]);
    held(
        &s.run("cancel", &["1"]),
        "Canceled",
        10_000_000,
        0,
        1_100_000,
    );
    let canceled = s.import(
        1,
        json!({"collateral_micros":1_100_000,"quantity_micros":2_500_000}),
    );
    held(&canceled, "Canceled", 8_900_000, 2_500_000, 0);
    assert_eq!(s.run("recover", &[]), canceled);
    assert_eq!(s.posts(), 1);
}

#[test]
fn kill_before_commit_sends_nothing_and_after_commit_retains_hold() {
    let s = Scenario::new(&[], 10_000_000);
    let input = s.input(1, "BUY");
    s.kill_at(
        "place",
        &[input.to_str().unwrap()],
        "before-prepared-commit",
    );
    assert_eq!(s.posts(), 0);
    assert_eq!(s.run("info", &[])["orders"], json!([]));
    s.kill_at("place", &[input.to_str().unwrap()], "after-prepared-commit");
    assert_eq!(s.posts(), 0);
    held(
        &s.run("recover", &[]),
        "UnknownHeld",
        10_000_000,
        0,
        2_200_000,
    );
    held(&s.run("info", &[]), "UnknownHeld", 10_000_000, 0, 2_200_000);
    s.kill_at(
        "release",
        &["1", "operator verified test venue"],
        "before-control-commit",
    );
    held(&s.run("info", &[]), "UnknownHeld", 10_000_000, 0, 2_200_000);
    s.kill_at(
        "release",
        &["1", "operator verified test venue"],
        "after-control-commit",
    );
    let released = s.run("info", &[]);
    held(&released, "Released", 10_000_000, 0, 0);
    assert_eq!(s.run("release", &["1", "repeat"]), released);
    assert_eq!(s.posts(), 0);
}

#[test]
fn every_reply_boundary_recovers_without_second_post() {
    for point in [
        "after-http",
        "after-response-commit",
        "after-observation-commit",
    ] {
        let s = Scenario::new(&["--list-lag", "9999", "--s5c", "null"], 10_000_000);
        let input = s.input(1, "BUY");
        s.kill_at("place", &[input.to_str().unwrap()], point);
        let recovered = s.run("recover", &[]);
        let expected = if point == "after-http" { "Live" } else { "Ack" };
        held(&recovered, expected, 10_000_000, 0, 2_200_000);
        assert_eq!(s.posts(), 1);
        assert_eq!(s.run("info", &[]), recovered);
    }
}

#[test]
fn kill_while_venue_holds_reply_adopts_by_hash() {
    let gate = std::env::temp_dir().join(format!("pm-never-release-{}", std::process::id()));
    let s = Scenario::new(&["--hold-until", gate.to_str().unwrap()], 10_000_000);
    let input = s.input(1, "BUY");
    let mut child = Process(
        s.command("place", &[input.to_str().unwrap()])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let log = fs::read_to_string(s.dir.join("venue-log")).unwrap_or_default();
        if log.contains("OUTCOME\tPOST\t/order") {
            break;
        }
        assert!(Instant::now() < deadline, "venue acceptance deadline");
        thread::sleep(Duration::from_millis(10));
    }
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    held(&s.run("recover", &[]), "Live", 10_000_000, 0, 2_200_000);
    assert_eq!(s.posts(), 1);
}

#[test]
fn null_replies_hold_funds_through_repeated_restart() {
    let s = Scenario::new(&["--drop-reply", "--get-null"], 10_000_000);
    s.place(1, "BUY");
    let held_state = s.run("recover", &[]);
    held(&held_state, "UnknownHeld", 10_000_000, 0, 2_200_000);
    assert_eq!(s.run("recover", &[]), held_state);
    assert!(!s
        .command("place", &[s.input(2, "BUY").to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(s.posts(), 1);
}

#[test]
fn crash_before_cancel_send_can_reconcile_and_cancel_again() {
    let s = Scenario::new(&[], 10_000_000);
    s.place(1, "BUY");
    s.kill_at("cancel", &["1"], "after-cancel-commit");
    held(
        &s.run("info", &[]),
        "CancelUnknown",
        10_000_000,
        0,
        2_200_000,
    );
    held(&s.run("recover", &[]), "Live", 10_000_000, 0, 2_200_000);
    held(&s.run("cancel", &["1"]), "Canceled", 10_000_000, 0, 0);
    assert_eq!(s.posts(), 1);
}

#[test]
fn durable_fill_replays_once_if_killed_before_balance_update() {
    for point in [
        "before-execution-evidence-commit",
        "after-execution-evidence-commit",
        "after-execution-commit",
    ] {
        let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
        s.place(1, "BUY");
        s.run("cancel", &["1"]);
        let file = s.execution(1, json!({}));
        s.kill_at("execution", &[file.to_str().unwrap()], point);
        if point == "before-execution-evidence-commit" {
            held(&s.run("info", &[]), "Matched", 10_000_000, 0, 2_200_000);
            s.run("execution", &[file.to_str().unwrap()]);
        }
        let state = s.run("info", &[]);
        held(&state, "Matched", 7_800_000, 5_000_000, 0);
        assert_eq!(s.run("recover", &[]), state);
        assert_eq!(s.run("info", &[]), state);
        assert_eq!(s.run("execution", &[file.to_str().unwrap()]), state);
        assert_eq!(s.posts(), 1);
    }
}

#[test]
fn repeated_ambiguous_cancel_cannot_release_cash() {
    let s = Scenario::new(&["--get-null"], 10_000_000);
    s.place(1, "BUY");
    s.run("cancel", &["1"]);
    held(
        &s.run("info", &[]),
        "CancelUnknown",
        10_000_000,
        0,
        2_200_000,
    );
    s.run("cancel", &["1"]);
    held(
        &s.run("info", &[]),
        "CancelUnknown",
        10_000_000,
        0,
        2_200_000,
    );
    assert_eq!(s.posts(), 1);
}

#[test]
fn actual_price_and_fees_drive_money_and_pending_credits_cannot_fund_sales() {
    let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
    let buy = s.input(1, "BUY");
    edit(
        &buy,
        json!({"cash_fee_cap":100_000,"share_fee_cap":100_000}),
    );
    held(
        &s.run("place", &[buy.to_str().unwrap()]),
        "Ack",
        10_000_000,
        0,
        2_300_000,
    );
    s.run("cancel", &["1"]);
    let execution = s.execution(
        1,
        json!({
            "collateral_micros":2_000_000,"cash_fee_micros":30_000,
            "share_fee_micros":100_000,"source":"stream"
        }),
    );
    let pending = s.run("execution", &[execution.to_str().unwrap()]);
    held(&pending, "Matched", 7_970_000, 4_900_000, 0);
    assert_eq!(pending["available_shares_micros"], 0);
    assert_eq!(pending["cash_fees_micros"], 30_000);
    assert_eq!(pending["share_fees_micros"], 100_000);
    assert_eq!(pending["alarm"], false);
    let sell = s.input(2, "SELL");
    edit(&sell, json!({"size":"4.9","cash_fee_cap":20_000}));
    s.rejects("place", &[sell.to_str().unwrap()]);
    edit(&execution, json!({"source":"direct"}));
    let final_buy = s.run("execution", &[execution.to_str().unwrap()]);
    assert_eq!(final_buy["available_shares_micros"], 4_900_000);
    assert_eq!(s.run("info", &[]), final_buy);
    s.run("place", &[sell.to_str().unwrap()]);
    s.run("cancel", &["2"]);
    let flat = s.import(
        2,
        json!({
            "side":"SELL","collateral_micros":2_200_000,
            "quantity_micros":4_900_000,"cash_fee_micros":20_000
        }),
    );
    assert_eq!(flat["cash_micros"], 10_150_000);
    assert_eq!(flat["inventory_micros"], 0);
    assert_eq!(flat["cash_fees_micros"], 50_000);
    assert_eq!(flat["alarm"], false);
    assert_eq!(s.run("recover", &[]), flat);
    assert_eq!(s.posts(), 2);
}

#[test]
fn sell_fee_reserves_shares_before_send_and_debits_them_only_once() {
    let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
    s.place(1, "BUY");
    s.run("cancel", &["1"]);
    s.import(1, json!({}));
    let sell = s.input(2, "SELL");
    edit(&sell, json!({"share_fee_cap":100_000}));
    s.rejects("place", &[sell.to_str().unwrap()]);
    assert_eq!(s.posts(), 1);
    edit(&sell, json!({"size":"4.9"}));
    let selling = s.run("place", &[sell.to_str().unwrap()]);
    assert_eq!(selling["orders"][1]["held"], 5_000_000);
    assert_eq!(selling["available_shares_micros"], 0);
    s.rejects("place", &[s.input(3, "SELL").to_str().unwrap()]);
    s.run("cancel", &["2"]);
    let terms = json!({"side":"SELL","quantity_micros":4_900_000,"share_fee_micros":100_000});
    let flat = s.import(2, terms.clone());
    assert_eq!(flat["inventory_micros"], 0);
    assert_eq!(flat["cash_micros"], 10_000_000);
    assert_eq!(flat["share_fees_micros"], 100_000);
    assert_eq!(flat["alarm"], false);
    assert_eq!(s.import(2, terms), flat);
    assert_eq!(s.run("recover", &[]), flat);
    assert_eq!(s.posts(), 2);
}

#[test]
fn only_direct_reversal_restores_money_and_order_lookup_does_not_reopen_it() {
    for point in [
        "before-execution-evidence-commit",
        "after-execution-evidence-commit",
        "after-execution-commit",
    ] {
        let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
        let buy = s.input(1, "BUY");
        edit(
            &buy,
            json!({"cash_fee_cap":100_000,"share_fee_cap":100_000}),
        );
        s.run("place", &[buy.to_str().unwrap()]);
        s.run("cancel", &["1"]);
        let file = s.execution(1, json!({"status":"provisional","collateral_micros":2_000_000,"cash_fee_micros":30_000,"share_fee_micros":100_000}));
        let pending = s.run("execution", &[file.to_str().unwrap()]);
        held(&pending, "Matched", 7_970_000, 4_900_000, 0);
        edit(&file, json!({"status":"reversed","source":"stream"}));
        assert_eq!(s.run("execution", &[file.to_str().unwrap()]), pending);
        edit(&file, json!({"source":"direct"}));
        s.kill_at("execution", &[file.to_str().unwrap()], point);
        if point == "before-execution-evidence-commit" {
            assert_eq!(s.run("info", &[]), pending);
            s.run("execution", &[file.to_str().unwrap()]);
        }
        let reversed = s.run("info", &[]);
        held(&reversed, "Canceled", 10_000_000, 0, 2_270_000);
        assert_eq!(reversed["financial_pending"], true);
        assert_eq!(reversed["cash_fees_micros"], 0);
        assert_eq!(reversed["share_fees_micros"], 0);
        assert_eq!(reversed["orders"][0]["net_filled_micros"], 0);
        assert_eq!(s.run("execution", &[file.to_str().unwrap()]), reversed);
        s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
        let reconciled = s.run("recover", &[]);
        held(&reconciled, "Canceled", 10_000_000, 0, 0);
        assert_eq!(reconciled["financial_pending"], false);
        assert_eq!(s.run("info", &[]), reconciled);
        assert_eq!(s.posts(), 1);
    }
}

#[test]
fn reversal_cannot_silently_increase_the_live_remainder() {
    let s = Scenario::new(&[], 10_000_000);
    s.place(1, "BUY");
    s.import(1, json!({"status":"provisional"}));
    let reversed = s.import(1, json!({"status":"reversed"}));
    held(&reversed, "Ack", 10_000_000, 0, 2_200_000);
    let inconsistent = s.run("recover", &[]);
    assert_eq!(inconsistent["alarm"], true);
    assert_eq!(inconsistent["financial_pending"], true);
    assert_eq!(inconsistent["orders"][0]["held"], 2_200_000);
    s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
    assert_eq!(s.run("info", &[]), inconsistent);
    assert_eq!(s.posts(), 1);
}

#[test]
fn conflicting_execution_terms_or_finality_fault_durably_without_changing_money() {
    for conflicting in [
        json!({"collateral_micros":2_000_000}),
        json!({"status":"reversed"}),
    ] {
        let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
        s.place(1, "BUY");
        s.run("cancel", &["1"]);
        let accepted = s.import(1, json!({}));
        assert_eq!(accepted["alarm"], false);
        assert_eq!(s.import(1, json!({})), accepted);
        let fault = s.import(1, conflicting);
        held(&fault, "Matched", 7_800_000, 5_000_000, 0);
        assert_eq!(fault["alarm"], true);
        assert_eq!(fault["orders"][0]["executed_micros"], 5_000_000);
        assert_eq!(s.run("info", &[]), fault);
        s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
        assert_eq!(s.posts(), 1);
    }
}

#[test]
fn malformed_execution_identity_or_missing_fees_never_enters_the_journal() {
    let s = Scenario::new(&[], 10_000_000);
    let before = s.place(1, "BUY");
    let segment = s.journal.join("seg-00000000000000000001.pmj");
    let bytes = fs::read(&segment).unwrap();
    for changes in [
        json!({"order_hash":format!("0x{}", "00".repeat(32))}),
        json!({"token":"1235"}),
        json!({"side":"SELL"}),
        json!({"quantity_micros":0}),
        json!({"cash_fee_micros":-1}),
        json!({"status":"confirmed"}),
        json!({"source":"unknown"}),
        json!({"evidence_id":""}),
    ] {
        let file = s.execution(1, changes);
        s.rejects("execution", &[file.to_str().unwrap()]);
        assert_eq!(fs::read(&segment).unwrap(), bytes);
    }
    let file = s.execution(1, json!({}));
    let mut value: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("share_fee_micros");
    fs::write(&file, value.to_string()).unwrap();
    s.rejects("execution", &[file.to_str().unwrap()]);
    assert_eq!(fs::read(&segment).unwrap(), bytes);
    assert_eq!(s.run("info", &[]), before);
}

#[test]
fn late_execution_overfill_and_fees_book_truth_and_hold_new_placements() {
    let s = Scenario::new(&[], 2_200_000);
    s.place(1, "BUY");
    held(&s.run("cancel", &["1"]), "Canceled", 2_200_000, 0, 0);
    let late = s.import(1, json!({"collateral_micros":2_640_000,"quantity_micros":6_000_000,"cash_fee_micros":100_000}));
    held(&late, "Canceled", -540_000, 6_000_000, 0);
    assert_eq!(late["available_cash_micros"], -540_000);
    assert_eq!(late["cash_fees_micros"], 100_000);
    assert_eq!(late["alarm"], true);
    assert_eq!(s.run("info", &[]), late);
    s.rejects("place", &[s.input(2, "SELL").to_str().unwrap()]);
    assert_eq!(s.posts(), 1);
}

#[test]
fn distinct_intent_cannot_reuse_a_signed_order_hash() {
    let s = Scenario::new(&[], 10_000_000);
    let before = s.place(1, "BUY");
    let other = s.input(2, "BUY");
    edit(&other, json!({"salt":1}));
    s.rejects("place", &[other.to_str().unwrap()]);
    assert_eq!(s.run("info", &[]), before);
    assert_eq!(s.posts(), 1);
}

#[test]
fn legacy_journal_keeps_its_limit_price_fold_and_rejects_new_accounting() {
    let s = Scenario::with_version(&["--fill-during-cancel-partial"], 10_000_000, 1);
    s.place(1, "BUY");
    let canceled = s.run("cancel", &["1"]);
    held(&canceled, "Canceled", 8_900_000, 2_500_000, 0);
    assert_eq!(canceled["accounting_version"], 1);
    assert_eq!(s.run("recover", &[]), canceled);
    s.rejects("execution", &[s.execution(1, json!({})).to_str().unwrap()]);
    assert_eq!(s.run("info", &[]), canceled);
    assert_eq!(s.posts(), 1);
}

#[test]
fn receipt_acquisition_is_journaled_once_and_recovery_does_not_contact_rpc() {
    for point in [
        "after-receipt-read",
        "after-execution-evidence-commit",
        "after-execution-commit",
    ] {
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
        let reading =
            receipt_rpc::reading(progress["orders"][0]["hash"].as_str().unwrap(), &wallet);
        let (a, b) = (
            receipt_rpc::Rpc::new(reading.clone()),
            receipt_rpc::Rpc::new(reading),
        );
        let config = s.dir.join("providers.json");
        fs::write(
            &config,
            json!({"providers":[a.endpoint,b.endpoint]}).to_string(),
        )
        .unwrap();
        let tx = format!("0x{}", "33".repeat(32));
        s.kill_at("settle", &["1", &tx, config.to_str().unwrap()], point);
        assert_eq!(a.calls().len(), 4);
        assert_eq!(b.calls().len(), 4);
        if point == "after-receipt-read" {
            assert_eq!(s.run("info", &[]), progress);
            s.run("settle", &["1", &tx, config.to_str().unwrap()]);
        }
        // Drop the independent servers before replay to prove offline recovery.
        drop(a);
        drop(b);
        let booked = s.run("info", &[]);
        held(&booked, "Matched", 7_970_000, 5_000_000, 0);
        assert_eq!(booked["cash_fees_micros"], 30_000);
        assert_eq!(booked["alarm"], false);
        assert_eq!(s.run("recover", &[]), booked);
        assert_eq!(s.run("info", &[]), booked);
        let next_reading =
            receipt_rpc::reading(progress["orders"][0]["hash"].as_str().unwrap(), &wallet);
        let (next_a, next_b) = (
            receipt_rpc::Rpc::new(next_reading.clone()),
            receipt_rpc::Rpc::new(next_reading),
        );
        fs::write(
            &config,
            json!({"providers":[next_a.endpoint,next_b.endpoint]}).to_string(),
        )
        .unwrap();
        assert_eq!(
            s.run("settle", &["1", &tx, config.to_str().unwrap()]),
            booked
        );
        assert_eq!(next_a.calls().len(), 4);
        assert_eq!(next_b.calls().len(), 4);
        s.rejects("execution", &[s.execution(1, json!({})).to_str().unwrap()]);
        assert_eq!(s.run("info", &[]), booked);
        assert_eq!(s.posts(), 1);
    }
}

#[test]
fn receipt_disagreement_keeps_money_held_and_manual_accounting_cannot_be_mixed() {
    let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
    s.place(1, "BUY");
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
    let reading = receipt_rpc::reading(progress["orders"][0]["hash"].as_str().unwrap(), &wallet);
    let mut bad = reading.clone();
    bad["canonical"]=json!(json!({"jsonrpc":"2.0","id":4,"result":{"number":"0x64","hash":format!("0x{}","99".repeat(32))}}).to_string());
    let (a, b) = (receipt_rpc::Rpc::new(reading), receipt_rpc::Rpc::new(bad));
    let config = s.dir.join("providers.json");
    fs::write(
        &config,
        json!({"providers":[a.endpoint,b.endpoint]}).to_string(),
    )
    .unwrap();
    let tx = format!("0x{}", "33".repeat(32));
    s.rejects("settle", &["1", &tx, config.to_str().unwrap()]);
    assert_eq!(s.run("info", &[]), progress);
    let manual = s.import(1, json!({}));
    s.rejects("settle", &["1", &tx, config.to_str().unwrap()]);
    assert_eq!(a.calls().len(), 4);
    assert_eq!(s.run("info", &[]), manual);
}
