//! Authenticated proxy forwards to the independent venue. Only public synthetic
//! credentials are used. Secret-bearing captures stay in test process memory.
use super::*;
use base64::{engine::general_purpose::URL_SAFE, Engine};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{atomic::AtomicBool, Arc, Mutex},
};
const OWNER: &str = "discovery-public-test-owner";
const PASSPHRASE: &str = "discovery-public-test-passphrase";
type CapturedCalls = Arc<Mutex<Vec<(String, Vec<u8>)>>>;
type OverrideReply = Arc<Mutex<Option<(u16, Vec<u8>)>>>;
pub(super) struct Proxy {
    pub(super) clock: clock_tests::ClockPeer,
    pub(super) market: market_tests::MarketPeer,
    pub(super) endpoint: String,
    calls: CapturedCalls,
    override_reply: OverrideReply,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
fn read_request(stream: &mut TcpStream) -> (String, BTreeMap<String, String>, Vec<u8>) {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        let (k, v) = line.trim().split_once(':').unwrap();
        headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
        assert!(headers.len() < 32);
    }
    let len: usize = headers
        .get("content-length")
        .map(|n| n.parse().unwrap())
        .unwrap_or(0);
    assert!(len <= 65_536);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    (first, headers, body)
}
impl Proxy {
    fn new(upstream: String, eoa: String) -> Self {
        let clock = clock_tests::ClockPeer::new();
        let time = clock.clone();
        let market = market_tests::MarketPeer::new();
        let metadata = market.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let override_reply = Arc::new(Mutex::new(None::<(u16, Vec<u8>)>));
        let (logged, done, replies) = (calls.clone(), stop.clone(), override_reply.clone());
        let worker = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let (first, headers, body) = read_request(&mut stream);
                let parts: Vec<_> = first.split_whitespace().collect();
                let (method, path) = (parts[0], parts[1]);
                if method == "GET" && path == "/time" {
                    assert!(body.is_empty());
                    assert!(headers
                        .keys()
                        .all(|h| !h.starts_with("poly_") && h != "authorization"));
                    time.reply(&mut stream);
                    continue;
                }
                if method == "GET" && path == "/markets/7" {
                    assert!(body.is_empty());
                    assert!(headers
                        .keys()
                        .all(|h| !h.starts_with("poly_") && h != "authorization"));
                    metadata.reply(&mut stream);
                    continue;
                }
                assert_eq!(headers["poly_api_key"], OWNER);
                assert_eq!(headers["poly_passphrase"], PASSPHRASE);
                assert_eq!(headers["poly_address"], eoa);
                assert!(!headers.contains_key("poly-api-key"));
                let secret: Vec<u8> = (0..32).collect();
                let signature = pm_sign::hmac(
                    &secret,
                    &[
                        headers["poly_timestamp"].as_bytes(),
                        method.as_bytes(),
                        path.as_bytes(),
                        &body,
                    ],
                )
                .unwrap();
                assert_eq!(headers["poly_signature"], URL_SAFE.encode(signature));
                time.capture(headers["poly_timestamp"].parse().unwrap());
                logged.lock().unwrap().push((method.into(), body.clone()));
                let mut target = TcpStream::connect(&upstream).unwrap();
                target
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                write!(target,"{method} {path} HTTP/1.1\r\nHost: {upstream}\r\nConnection: close\r\nPOLY-API-KEY: pm-mock-test-credential\r\nX-Pm-Owner: {OWNER}\r\nContent-Length: {}\r\n\r\n",body.len()).unwrap();
                target.write_all(&body).unwrap();
                let mut response = Vec::new();
                target.read_to_end(&mut response).unwrap();
                let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                let status = std::str::from_utf8(&response[..split])
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .parse::<u16>()
                    .unwrap();
                let mut projected = response[split + 4..].to_vec();
                if let Ok(mut value) = serde_json::from_slice::<Value>(&projected) {
                    if let Some(object) = value.as_object_mut() {
                        object.insert("unknown_secret".into(), json!(PASSPHRASE));
                    }
                    projected = serde_json::to_vec(&value).unwrap();
                }
                let (status, projected) = replies
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap_or((status, projected));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    projected.len()
                );
                let _ = stream.write_all(&projected);
            }
        });
        Self {
            clock,
            market,
            endpoint,
            calls,
            override_reply,
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}
pub(super) fn setup(kind: u8) -> (Scenario, Proxy, PathBuf) {
    setup_role(kind, pm_venue::WalletSigner::Owner)
}
pub(super) fn setup_role(kind: u8, role: pm_venue::WalletSigner) -> (Scenario, Proxy, PathBuf) {
    let mut s = Scenario::with_version(&[], 10_000_000, 4);
    let mut identity = identity_tests::identity(kind, pm_venue::CTF_EXCHANGE);
    let key = if role.is_owner() { [2; 32] } else { [3; 32] };
    if !role.is_owner() {
        identity["wallet_signer"] = json!("session_key");
        identity["signer"] = json!(format!(
            "0x{}",
            hex::encode(pm_sign::EoaSigner::new(&key).unwrap().address().unwrap())
        ));
    }
    let proxy = Proxy::new(s.addr.clone(), identity["signer"].as_str().unwrap().into());
    let directory = s.dir.join("key-directory");
    fs::create_dir(&directory).unwrap();
    s.credential_directory = Some(directory);
    identity_tests::write_key(&s, hex::encode(key).as_bytes());
    let identity_path = s.dir.join("identity.json");
    fs::write(&identity_path, identity.to_string()).unwrap();
    let mut credentials = clob::fixture()["credentials"].clone();
    credentials["address"] = identity["signer"].clone();
    let secret = s.dir.join("api.json");
    fs::write(&secret, credentials.to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(secret, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let config = s.dir.join("clob.json");
    fs::write(
        &config,
        json!({"endpoint":proxy.endpoint,"credentials_file":"api.json"}).to_string(),
    )
    .unwrap();
    let opened = s.run(
        "init-clob",
        &[
            "10000000",
            "1234",
            identity_path.to_str().unwrap(),
            config.to_str().unwrap(),
        ],
    );
    assert_eq!(
        opened["accounting_version"],
        if role.is_owner() { 4 } else { 5 }
    );
    assert_eq!(opened["account"], identity);
    (s, proxy, config)
}
pub(super) fn secrets_absent(s: &Scenario, proxy: &Proxy) {
    let bytes = identity_tests::segment(s);
    let mut canaries = vec![
        OWNER.to_owned(),
        PASSPHRASE.into(),
        hex::encode([2; 32]),
        hex::encode([3; 32]),
        clob::fixture()["credentials"]["api_secret"]
            .as_str()
            .unwrap()
            .into(),
    ];
    for (method, body) in proxy.calls.lock().unwrap().iter() {
        if method == "POST" {
            let value: Value = serde_json::from_slice(body).unwrap();
            let signature = value["order"]["signature"].as_str().unwrap();
            canaries.push(signature.into());
            if signature.len() == 962 {
                // The inner ERC-7739 signature is sensitive independently of the envelope.
                canaries.push(signature.get(258..892).unwrap().into());
            }
        }
    }
    for canary in canaries {
        for text in [canary.clone(), hex::encode(&canary)] {
            assert!(
                !bytes.windows(text.len()).any(|b| b == text.as_bytes()),
                "secret persisted"
            );
        }
    }
}
#[test]
fn authenticated_order_roundtrip_redacts_secrets_and_replays_offline() {
    for (kind, role) in [
        (0, pm_venue::WalletSigner::Owner),
        (3, pm_venue::WalletSigner::Owner),
        (3, pm_venue::WalletSigner::SessionKey),
    ] {
        let (s, proxy, config) = setup_role(kind, role);
        let config = config.to_str().unwrap();
        let state = s.run("place-clob", &[config, s.input(1, "BUY").to_str().unwrap()]);
        held(&state, "Ack", 10_000_000, 0, 2_200_000);
        identity_tests::remove_key(&s);
        fs::remove_file(s.dir.join("identity.json")).unwrap();
        s.run("recover-clob", &[config]);
        let canceled = s.run("cancel-clob", &[config, "1"]);
        held(&canceled, "Canceled", 10_000_000, 0, 0);
        assert_eq!(s.posts(), 1);
        secrets_absent(&s, &proxy);
        assert!(proxy
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| m == "DELETE"));
        drop(proxy);
        fs::remove_file(s.dir.join("api.json")).unwrap();
        fs::remove_file(config).unwrap();
        assert_eq!(s.run("info", &[]), canceled);
    }
}
#[test]
fn authenticated_crashes_never_repost_or_resign() {
    for point in [
        "after-prepared-commit",
        "after-http",
        "after-response-commit",
        "after-observation-commit",
    ] {
        let (s, proxy, config) = setup(3);
        let config = config.to_str().unwrap();
        s.kill_at(
            "place-clob",
            &[config, s.input(1, "BUY").to_str().unwrap()],
            point,
        );
        identity_tests::remove_key(&s);
        let state = s.run("recover-clob", &[config]);
        held(
            &state,
            if point == "after-prepared-commit" {
                "UnknownHeld"
            } else if point == "after-http" {
                "Live"
            } else {
                "Ack"
            },
            10_000_000,
            0,
            2_200_000,
        );
        assert_eq!(s.posts(), usize::from(point != "after-prepared-commit"));
        secrets_absent(&s, &proxy);
        assert_eq!(s.run("info", &[]), state);
    }
    let (s, proxy, config) = setup(0);
    let config = config.to_str().unwrap();
    s.run("place-clob", &[config, s.input(1, "BUY").to_str().unwrap()]);
    s.kill_at("cancel-clob", &[config, "1"], "after-cancel-commit");
    identity_tests::remove_key(&s);
    let state = s.run("recover-clob", &[config]);
    assert_ne!(state["orders"][0]["state"], "Canceled");
    held(
        &s.run("cancel-clob", &[config, "1"]),
        "Canceled",
        10_000_000,
        0,
        0,
    );
    assert_eq!(s.posts(), 1);
    secrets_absent(&s, &proxy);
}
#[test]
fn account_mismatch_and_legacy_transport_fail_before_network() {
    let (s, proxy, config) = setup(0);
    let before = identity_tests::segment(&s);
    let input = s.input(1, "BUY");
    s.rejects("place", &[input.to_str().unwrap()]);
    s.rejects("recover", &[]);
    s.rejects("cancel", &["1"]);
    let api = s.dir.join("api.json");
    let original = fs::read(&api).unwrap();
    edit(&api, json!({"api_key":"other-owner"}));
    s.rejects(
        "place-clob",
        &[config.to_str().unwrap(), input.to_str().unwrap()],
    );
    fs::write(&api, &original).unwrap();
    edit(&api, json!({"address":format!("0x{}","11".repeat(20))}));
    s.rejects("recover-clob", &[config.to_str().unwrap()]);
    fs::write(&api, original).unwrap();
    edit(&config, json!({"endpoint":"http://127.0.0.1:1"}));
    s.rejects(
        "place-clob",
        &[config.to_str().unwrap(), input.to_str().unwrap()],
    );
    assert_eq!(identity_tests::segment(&s), before);
    assert!(proxy.calls.lock().unwrap().is_empty());
    assert_eq!(s.posts(), 0);
}
#[test]
fn arbitrary_authenticated_errors_are_digest_only_and_hold_risk() {
    for status in [200, 400, 500] {
        let (s, proxy, config) = setup(0);
        *proxy.override_reply.lock().unwrap() =
            Some((status, format!("untrusted-error-{PASSPHRASE}").into_bytes()));
        let state = s.run(
            "place-clob",
            &[
                config.to_str().unwrap(),
                s.input(1, "BUY").to_str().unwrap(),
            ],
        );
        assert_eq!(state["orders"][0]["held"], 2_200_000);
        assert_ne!(state["orders"][0]["state"], "Ack");
        secrets_absent(&s, &proxy);
        assert_eq!(s.run("info", &[]), state);
        assert_eq!(s.posts(), 1);
    }
}

#[test]
fn production_new_order_gate_cannot_be_bypassed_by_configuration() {
    let s = Scenario::with_version(&[], 10_000_000, 4);
    let identity = identity_tests::identity(0, pm_venue::CTF_EXCHANGE);
    let identity_path = s.dir.join("identity.json");
    fs::write(&identity_path, identity.to_string()).unwrap();
    let api = s.dir.join("api.json");
    let mut credentials = clob::fixture()["credentials"].clone();
    credentials["address"] = identity["signer"].clone();
    fs::write(&api, credentials.to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&api, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let config = s.dir.join("clob.json");
    fs::write(
        &config,
        json!({"endpoint":"https://clob.polymarket.com","credentials_file":"api.json"}).to_string(),
    )
    .unwrap();
    s.run(
        "init-clob",
        &[
            "10000000",
            "1234",
            identity_path.to_str().unwrap(),
            config.to_str().unwrap(),
        ],
    );
    let before = identity_tests::segment(&s);
    let output = s
        .command(
            "place-clob",
            &[
                config.to_str().unwrap(),
                s.input(1, "BUY").to_str().unwrap(),
            ],
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("production placements held"));
    assert_eq!(identity_tests::segment(&s), before);
    assert_eq!(s.posts(), 0);
}
