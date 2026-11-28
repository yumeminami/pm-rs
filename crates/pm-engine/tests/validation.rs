//! Rejected inputs leave the journal and money unchanged, even across reopen.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Journal(PathBuf);
impl Drop for Journal {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(args: &[&str]) -> pm_engine::Result<String> {
    pm_engine::run(args.iter().map(|s| (*s).into()).collect())
}
#[test]
fn invalid_input_and_remote_hosts_do_not_modify_journal() {
    let root = Journal(std::env::temp_dir().join(format!(
        "pm-engine-validation-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    fs::create_dir(&root.0).unwrap();
    let dir = root.0.join("journal");
    let dir = dir.to_str().unwrap();
    let init = run(&["init", dir, "10000000", "1234"]).unwrap();
    let file = root.0.join("intent.json");
    let base = json!({"id":1,"token":"1234","side":"BUY","price":"0.44","size":"5","order_type":"GTD","expiration":2000000000u64,"salt":1,"timestamp_ms":1700000000000u64});
    for (key, value) in [
        ("price", json!("0.445")),
        ("size", json!("5.001")),
        ("token", json!("9876")),
        ("side", json!("SELL")),
        ("expiration", json!(0)),
        ("size", json!("1000000000000000000")),
        ("cash_fee_cap", json!(8_000_000)),
        ("cash_fee_cap", json!(i64::MAX)),
        ("share_fee_cap", json!(-1)),
    ] {
        let mut invalid = base.clone();
        invalid[key] = value;
        fs::write(&file, invalid.to_string()).unwrap();
        assert!(run(&["place", dir, "127.0.0.1:1", file.to_str().unwrap()]).is_err());
        assert_eq!(run(&["info", dir]).unwrap(), init);
    }
    fs::write(&file, vec![b' '; 16_385]).unwrap();
    assert!(run(&["place", dir, "127.0.0.1:1", file.to_str().unwrap()]).is_err());
    assert_eq!(run(&["info", dir]).unwrap(), init);
    fs::write(&file, base.to_string()).unwrap();
    for host in [
        "1.1.1.1:80",
        "clob.polymarket.com:443",
        "http://127.0.0.1:80",
        "127.0.0.1:0",
    ] {
        assert!(run(&["place", dir, host, file.to_str().unwrap()]).is_err());
    }
    let state: Value = serde_json::from_str(&run(&["info", dir]).unwrap()).unwrap();
    assert_eq!(state["orders"], json!([]));
    assert_eq!(state["available_cash_micros"], 10_000_000);
}
