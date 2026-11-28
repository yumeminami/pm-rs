//! Full process path, durable raw evidence and policy failures before key loading.
use super::*;
use std::{
    io::Write,
    net::TcpStream,
    sync::{atomic::AtomicUsize, Arc, Mutex},
};
#[derive(Clone)]
pub(super) struct MarketPeer {
    settings: Arc<Mutex<Value>>,
    calls: Arc<AtomicUsize>,
}
impl MarketPeer {
    pub fn new() -> Self {
        Self {
            settings: Arc::new(Mutex::new(json!({"status":200,"body":{}}))),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
    pub fn set(&self, body: Value) {
        self.settings.lock().unwrap()["body"] = body;
    }
    pub fn reply(&self, stream: &mut TcpStream) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let config = self.settings.lock().unwrap().clone();
        let body = config["body"].to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {} test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            config["status"],
            body.len()
        );
    }
}
fn open_market() -> Value {
    // Choose a genuinely aligned current interval. Near its boundary, wait at
    // most 25 s for a stable test interval; do not invent an unaligned market.
    let deadline = Instant::now() + Duration::from_secs(25);
    let now = loop {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        if (2..280).contains(&(seconds % 300)) {
            break seconds;
        }
        assert!(Instant::now() < deadline, "market window test watchdog");
        thread::sleep(Duration::from_millis(100));
    };
    let start = now / 300 * 300;
    let date = time::Timestamp::from_seconds(i64::try_from(start + 300).unwrap()).unwrap();
    json!({"id":"7","slug":format!("btc-updown-5m-{start}"),"conditionId":format!("0x{}","42".repeat(32)),
        "version":"v1","outcomes":["Down","Up"],"outcomePrices":"[\"0.3\",\"0.7\"]","clobTokenIds":["5678","1234"],
        "positionIds":["9999","9998"],"orderPriceMinTickSize":0.001,"orderMinSize":5,"negRisk":false,
        "endDate":format!("{}T{:02}:{:02}:{:02}Z",date.date(),date.hour(),date.minute(),date.second()),"closedTime":null,
        "active":true,"closed":false,"acceptingOrders":true,"enableOrderBook":true})
}
fn source(s: &Scenario, proxy: &auth_orders::Proxy) -> PathBuf {
    let path = s.dir.join("market.json");
    fs::write(
        &path,
        json!({"endpoint":proxy.endpoint,"market_id":"7","outcome":"Up"}).to_string(),
    )
    .unwrap();
    path
}
fn gate(state: &Value, value: &str) {
    assert_eq!(state["market"]["gate"], value, "{state}");
}
fn input(s: &Scenario, id: u64) -> PathBuf {
    let path = s.input(id, "BUY");
    edit(
        &path,
        json!({"price":"0.431","order_type":"FAK","expiration":0}),
    );
    path
}
fn bind(s: &Scenario, proxy: &auth_orders::Proxy) -> (PathBuf, Value) {
    let body = open_market();
    proxy.market.set(body.clone());
    let source = source(s, proxy);
    gate(
        &s.run("check-market", &[source.to_str().unwrap()]),
        "Checked",
    );
    (source, body)
}
#[test]
fn market_public_read_is_keyless_and_actual_tick_reaches_authenticated_post() {
    let (s, proxy, clob) = auth_orders::setup_role(3, pm_venue::WalletSigner::SessionKey);
    let api = fs::read(s.dir.join("api.json")).unwrap();
    fs::remove_file(s.dir.join("api.json")).unwrap();
    identity_tests::remove_key(&s);
    let (source, _) = bind(&s, &proxy);
    let state = s.run("info", &[]);
    assert_eq!(state["market"]["state"]["last"]["data"]["selected"], 1);
    fs::write(s.dir.join("api.json"), api).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(s.dir.join("api.json"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    identity_tests::write_key(&s, hex::encode([3; 32]).as_bytes());
    let state = s.run(
        "place-clob",
        &[clob.to_str().unwrap(), input(&s, 1).to_str().unwrap()],
    );
    assert_eq!(s.posts(), 1);
    assert_eq!(proxy.market.calls.load(Ordering::Relaxed), 2);
    assert_eq!(state["market"]["state"]["last_order"]["allowed"], true);
    identity_tests::remove_key(&s);
    let mut body = open_market();
    body["closed"] = json!(true);
    proxy.market.set(body);
    gate(&s.run("check-market", &[source.to_str().unwrap()]), "Held");
    let canceled = s.run("cancel-clob", &[clob.to_str().unwrap(), "1"]);
    assert_eq!(canceled["orders"][0]["state"], "Canceled");
    assert_eq!(s.posts(), 1);
    auth_orders::secrets_absent(&s, &proxy);
    drop(proxy);
    for path in [source, clob, s.dir.join("api.json")] {
        fs::remove_file(path).unwrap();
    }
    assert_eq!(s.run("info", &[]), canceled);
}
#[test]
fn later_metadata_faults_invalidate_success_and_never_load_a_signing_key() {
    for (field, value, reason) in [
        ("version", json!("v2"), "Read"),
        ("clobTokenIds", json!(["5678", "9999"]), "Read"),
        ("negRisk", json!(true), "Unsupported"),
        (
            "conditionId",
            json!(format!("0x{}", "43".repeat(32))),
            "Context",
        ),
        ("closed", json!(true), "Closed"),
        ("acceptingOrders", json!(false), "Closed"),
        ("endDate", json!("2026-01-01T00:00:00Z"), "Unsupported"),
        ("orderPriceMinTickSize", Value::Null, "Read"),
    ] {
        let (s, proxy, clob) = auth_orders::setup(3);
        let (_, mut body) = bind(&s, &proxy);
        body[field] = value;
        proxy.market.set(body);
        identity_tests::remove_key(&s);
        let output = s
            .command(
                "place-clob",
                &[clob.to_str().unwrap(), input(&s, 1).to_str().unwrap()],
            )
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("LocalPolicy"));
        let state = s.run("info", &[]);
        gate(&state, "Held");
        assert_eq!(state["market"]["state"]["fault"], reason, "{field}");
        assert!(state["orders"].as_array().unwrap().is_empty());
        assert_eq!(s.posts(), 0);
    }
}
#[test]
fn local_tick_size_and_expiration_rejections_are_recorded_before_prepared() {
    let (s, proxy, clob) = auth_orders::setup(3);
    bind(&s, &proxy);
    identity_tests::remove_key(&s);
    for (changes, reason) in [
        (json!({"price":"0.4311"}), "Tick"),
        (json!({"size":"4.99"}), "Size"),
        (json!({"expiration":1}), "InvalidInput"),
    ] {
        let path = input(&s, 1);
        edit(&path, changes);
        s.rejects(
            "place-clob",
            &[clob.to_str().unwrap(), path.to_str().unwrap()],
        );
        let state = s.run("info", &[]);
        gate(&state, "Checked");
        assert_eq!(state["market"]["state"]["last_order"]["reason"], reason);
        assert_eq!(state["market"]["state"]["last_order"]["allowed"], false);
        assert!(state["orders"].as_array().unwrap().is_empty());
        assert_eq!(s.posts(), 0);
    }
}
#[test]
fn market_crash_prefixes_and_raw_objects_replay_offline() {
    for point in [
        "after-market-begin",
        "after-market-read",
        "after-market-raw-commit",
        "after-market-round-commit",
    ] {
        let (s, proxy, _) = auth_orders::setup(3);
        let (source, _) = bind(&s, &proxy);
        s.kill_at("check-market", &[source.to_str().unwrap()], point);
        let state = s.run("info", &[]);
        gate(
            &state,
            if point == "after-market-round-commit" {
                "Checked"
            } else {
                "Held"
            },
        );
        drop(proxy);
        identity_tests::remove_key(&s);
        fs::remove_file(s.dir.join("api.json")).unwrap();
        fs::remove_file(source).unwrap();
        assert_eq!(s.run("info", &[]), state);
        assert_eq!(s.posts(), 0);
    }
}
#[test]
fn missing_corrupt_or_unwritable_raw_evidence_cannot_qualify() {
    for fault in ["missing", "corrupt", "directory"] {
        let (s, proxy, _) = auth_orders::setup(3);
        if fault == "directory" {
            let body = open_market();
            let hash = hex::encode(pm_codec::sha256(body.to_string().as_bytes()));
            proxy.market.set(body);
            fs::create_dir_all(s.journal.join("evidence").join(format!("{hash}.bin"))).unwrap();
            s.rejects("check-market", &[source(&s, &proxy).to_str().unwrap()]);
            gate(&s.run("info", &[]), "Held");
        } else {
            bind(&s, &proxy);
            let path = fs::read_dir(s.journal.join("evidence"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            if fault == "missing" {
                fs::remove_file(path).unwrap();
            } else {
                fs::write(path, b"tampered").unwrap();
            }
            s.rejects("info", &[]);
        }
        assert_eq!(s.posts(), 0);
    }
}
