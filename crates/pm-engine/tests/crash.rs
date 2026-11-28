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
        let output = Command::new(ENGINE)
            .arg("init")
            .arg(&journal)
            .arg(cash.to_string())
            .arg("1234")
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        Self {
            dir,
            journal,
            venue,
            addr,
        }
    }
    fn input(&self, id: u64, side: &str) -> PathBuf {
        let file = self.dir.join(format!("intent-{id}.json"));
        fs::write(&file, json!({"id":id,"token":"1234","side":side,"price":"0.44","size":"5","order_type":"GTD","expiration":2000000000,"salt":id,"timestamp_ms":1700000000000u64}).to_string()).unwrap();
        file
    }
    fn command(&self, action: &str, extra: &[&str]) -> Command {
        let mut c = Command::new(ENGINE);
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
fn held(value: &Value, state: &str, cash: i64, inventory: i64, hold: i64) {
    assert_eq!(value["orders"][0]["state"], state);
    assert_eq!(value["cash_micros"], cash);
    assert_eq!(value["inventory_micros"], inventory);
    assert_eq!(value["orders"][0]["held"], hold);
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
    let bought = s.run("cancel", &["1"]);
    held(&bought, "Matched", 7_800_000, 5_000_000, 0);
    assert_eq!(s.run("recover", &[]), bought);
    assert_eq!(s.run("info", &[]), bought);
    s.place(2, "SELL");
    let flat = s.run("cancel", &["2"]);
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
    let canceled = s.run("cancel", &["1"]);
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
    let s = Scenario::new(&["--fill-during-cancel"], 10_000_000);
    s.place(1, "BUY");
    s.kill_at("cancel", &["1"], "after-trade-commit");
    let state = s.run("info", &[]);
    held(&state, "Matched", 7_800_000, 5_000_000, 0);
    assert_eq!(s.run("recover", &[]), state);
    assert_eq!(s.run("info", &[]), state);
    assert_eq!(s.posts(), 1);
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
