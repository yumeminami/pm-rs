//! Public time service alongside the independently authenticated order proxy.
use super::*;
use std::{
    io::Write,
    net::TcpStream,
    sync::{atomic::AtomicUsize, Arc, Mutex},
};
#[derive(Clone)]
pub(super) struct ClockPeer {
    settings: Arc<Mutex<Value>>,
    calls: Arc<AtomicUsize>,
    timestamps: Arc<Mutex<Vec<u64>>>,
}
impl ClockPeer {
    pub fn new() -> Self {
        Self {
            settings: Arc::new(Mutex::new(json!({"status":200,"offset":0,"delay_ms":0}))),
            calls: Arc::new(AtomicUsize::new(0)),
            timestamps: Arc::new(Mutex::new(Vec::new())),
        }
    }
    pub fn set(&self, changes: Value) {
        self.settings
            .lock()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
    }
    pub fn capture(&self, t: u64) {
        self.timestamps.lock().unwrap().push(t);
    }
    pub fn reply(&self, stream: &mut TcpStream) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let config = self.settings.lock().unwrap().clone();
        let seconds = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap()
            + config["offset"].as_i64().unwrap();
        let body = config["body"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| seconds.to_string());
        thread::sleep(Duration::from_millis(config["delay_ms"].as_u64().unwrap()));
        let status = config["status"].as_u64().unwrap();
        let _ = write!(
            stream,
            "HTTP/1.1 {status} test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
}
fn gate(state: &Value, value: &str) {
    assert_eq!(state["clock"]["gate"], value, "{state}");
}

#[test]
fn clock_is_keyless_and_fresh_samples_drive_authenticated_order_timestamps() {
    let (s, proxy, clob) = auth_orders::setup_role(3, pm_venue::WalletSigner::SessionKey);
    proxy.clock.set(json!({"offset":2}));
    let api = fs::read(s.dir.join("api.json")).unwrap();
    fs::remove_file(s.dir.join("api.json")).unwrap();
    identity_tests::remove_key(&s);
    gate(&s.run("check-clock", &[]), "Checked");
    assert_eq!(proxy.clock.calls.load(Ordering::Relaxed), 1);
    fs::write(s.dir.join("api.json"), api).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(s.dir.join("api.json"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    identity_tests::write_key(&s, hex::encode([3; 32]).as_bytes());
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let state = s.run(
        "place-clob",
        &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
    );
    gate(&state, "Checked");
    assert_eq!(s.posts(), 1);
    assert_eq!(proxy.clock.calls.load(Ordering::Relaxed), 2);
    assert!(proxy.clock.timestamps.lock().unwrap()[0] > before);
    identity_tests::remove_key(&s);
    proxy
        .clock
        .set(json!({"body":"{\"secret\":\"clock-private-canary\"}"}));
    let recovered = s.run("recover-clob", &[clob.to_str().unwrap()]);
    gate(&recovered, "Held");
    let canceled = s.run("cancel-clob", &[clob.to_str().unwrap(), "1"]);
    gate(&canceled, "Held");
    assert_eq!(canceled["orders"][0]["state"], "Canceled");
    assert_eq!(s.posts(), 1);
    let bytes = identity_tests::segment(&s);
    assert!(!bytes
        .windows(b"clock-private-canary".len())
        .any(|b| b == b"clock-private-canary"));
    auth_orders::secrets_absent(&s, &proxy);
    drop(proxy);
    fs::remove_file(s.dir.join("api.json")).unwrap();
    fs::remove_file(clob).unwrap();
    assert_eq!(s.run("info", &[]), canceled);
}
#[test]
fn earlier_clock_success_cannot_authorize_a_later_failed_sample() {
    for fault in [
        json!({"offset":20}),
        json!({"body":"null"}),
        json!({"status":503}),
        json!({"delay_ms":2100}),
    ] {
        let (s, proxy, clob) = auth_orders::setup(3);
        gate(&s.run("check-clock", &[]), "Checked");
        proxy.clock.set(fault);
        s.rejects(
            "place-clob",
            &[clob.to_str().unwrap(), s.input(1, "BUY").to_str().unwrap()],
        );
        gate(&s.run("info", &[]), "Held");
        assert_eq!(s.posts(), 0);
    }
}
#[test]
fn clock_crash_prefixes_replay_without_a_runtime_lease_or_network() {
    for point in [
        "after-clock-begin",
        "after-clock-read",
        "after-clock-round-commit",
    ] {
        let (s, proxy, _) = auth_orders::setup(3);
        gate(&s.run("check-clock", &[]), "Checked");
        s.kill_at("check-clock", &[], point);
        let state = s.run("info", &[]);
        gate(
            &state,
            if point == "after-clock-round-commit" {
                "Checked"
            } else {
                "Held"
            },
        );
        identity_tests::remove_key(&s);
        drop(proxy);
        fs::remove_file(s.dir.join("api.json")).unwrap();
        assert_eq!(s.run("info", &[]), state);
        assert_eq!(s.posts(), 0);
    }
}
