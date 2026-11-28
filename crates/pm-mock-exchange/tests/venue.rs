//! Exercise durable venue truth through the binary's public TCP interface.
#![allow(clippy::panic_in_result_fn)]
use pm_mock_exchange::{
    api,
    auth::CREDENTIAL,
    http,
    state::{State, Status},
    Domain, Error,
};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddrV4, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const ID: &str = "0xe581c528f2d1ea9d2706b099c400ca7dd836f049a273e78b3541103d3c57d909";
fn envelope() -> String {
    let maker = "0x53401B8A61e03C52c0122a50bcDeBa8092af8Fb1";
    let zero = "0".repeat(64);
    format!(
        r#"{{"order":{{"salt":123456789012345,"maker":"{maker}","signer":"{maker}","tokenId":"12345678900000000000000000000000000000000000000000000000000000000000000000001","makerAmount":"5500000","takerAmount":"10000000","side":"BUY","expiration":"0","signatureType":0,"timestamp":"1700000000000","metadata":"0x{zero}","builder":"0x{zero}","signature":"0x00"}},"owner":"tester","orderType":"GTC"}}"#
    )
}
struct Server {
    child: Child,
    addr: SocketAddrV4,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Server {
    fn start(dir: &Path, init: bool) -> TestResult<Self> {
        Self::start_with(
            dir,
            init,
            Command::new(env!("CARGO_BIN_EXE_pm-mock-exchange")),
        )
    }
    fn start_with(dir: &Path, init: bool, command: Command) -> TestResult<Self> {
        Self::with_timeouts(dir, init, command, "200", "200")
    }
    fn with_timeouts(
        dir: &Path,
        init: bool,
        mut command: Command,
        idle: &str,
        read: &str,
    ) -> TestResult<Self> {
        let mut child = command
            .args(init.then_some("--init"))
            .args(["--idle-timeout-ms", idle, "--read-timeout-ms", read])
            .args(["--chain-id", "137", "--bind", "127.0.0.1:0", "--state"])
            .arg(dir.join("snapshot"))
            .arg("--log")
            .arg(dir.join("request-log.txt"))
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("missing stdout")?).read_line(&mut line)?;
        if line.is_empty() {
            return Err(format!("venue exited before binding: {}", child.wait()?).into());
        }
        Ok(Self {
            child,
            addr: line.trim().parse()?,
        })
    }
    fn request(
        &self,
        method: &str,
        path: &str,
        body: &str,
        key: Option<&str>,
        status: u16,
    ) -> TestResult<String> {
        let mut sock = TcpStream::connect(self.addr)?;
        sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        let auth = key
            .map(|k| format!("poly-api-key: {k}\r\n"))
            .unwrap_or_default();
        write!(sock,"{method} {path} HTTP/1.1\r\n{auth}x-pm-intent: intent-1\r\nContent-Length: {}\r\n\r\n{body}",body.len())?;
        let mut response = String::new();
        sock.read_to_string(&mut response)?;
        let (head, body) = response
            .split_once("\r\n\r\n")
            .ok_or("missing response body")?;
        assert!(
            head.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        Ok(body.into())
    }
}
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn durable_order_lifecycle_and_request_log() -> TestResult {
    let path = std::env::temp_dir().join(format!("pm-venue-{}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = Temp(path);
    let snapshot = dir.0.join("snapshot");
    let s = Server::start(&dir.0, true)?;
    let key = Some(CREDENTIAL);
    let post = envelope();
    for bad in [None, Some("wrong")] {
        s.request("POST", "/order", &post, bad, 401)?;
    }
    s.request(
        "POST",
        "/order",
        &post.replace("\"signatureType\":0", "\"signatureType\":4"),
        key,
        400,
    )?;
    assert!(fs::read_to_string(&snapshot)?.contains("\nposts\t3\n"));
    let got = s.request("POST", "/order", &post, key, 200)?;
    assert_eq!(
        got,
        format!(r#"{{"success":true,"orderID":"{ID}","status":"live"}}"#)
    );
    assert!(fs::read_to_string(dir.0.join("request-log.txt"))?
        .lines()
        .any(|l| l == format!("OUTCOME\tPOST\t/order\tintent-1\t{ID}\t200")));
    assert!(fs::read_to_string(&snapshot)?.contains(ID));
    drop(s);
    let s = Server::start(&dir.0, false)?;
    let path = format!("/data/order/{ID}");
    let open = s.request("GET", &path, "", key, 200)?;
    // docs/evidence/m0/protocol_samples.md, Exact lookup (L2).
    for field in [
        r#""maker_address":"0x53401b8a61e03c52c0122a50bcdeba8092af8fb1""#,
        r#""order_type":"GTC""#,
        &format!(r#""market":"{}""#, api::FAKE_CONDITION_ID),
        r#""size_matched":"0.000000""#,
        r#""asset_id":"12345678900000000000000000000000000000000000000000000000000000000000000000001""#,
        r#""side":"BUY""#,
        r#""price":"0.550000""#,
        r#""original_size":"10.000000""#,
        r#""status":"LIVE""#,
    ] {
        assert!(open.contains(field), "{open}");
    }
    assert!(s
        .request("GET", "/data/orders", "", key, 200)?
        .contains(&open));
    assert!(s
        .request("POST", "/order", &post, key, 400)?
        .contains(&format!("order {ID} is invalid. Duplicated.")));
    assert!(fs::read_to_string(&snapshot)?.contains("\nposts\t5\n"));
    let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
    assert!(log.contains(&format!(
        "ATTEMPT\tPOST\t/order\tintent-1\nOUTCOME\tPOST\t/order\tintent-1\t{ID}\t400\n"
    )));
    s.request("GET", "/data/order/nope", "", key, 400)?;
    let unknown = format!("0x{}", "0".repeat(64));
    assert_eq!(
        s.request("GET", &format!("/data/order/{unknown}"), "", key, 404)?,
        r#"{"error":"Order not found"}"#
    );
    let cancel = format!(r#"{{"orderID":"{ID}"}}"#);
    // docs/evidence/m0/protocol_samples.md, Cancel (L2).
    assert_eq!(
        s.request("DELETE", "/order", &cancel, key, 200)?,
        format!(r#"{{"canceled":["{ID}"],"not_canceled":{{}}}}"#)
    );
    assert_eq!(
        s.request("DELETE", "/order", &cancel, key, 200)?,
        format!(r#"{{"canceled":[],"not_canceled":{{"{ID}":"already canceled or matched"}}}}"#)
    );
    assert!(s
        .request("GET", &path, "", key, 200)?
        .contains(r#""status":"CANCELED""#));
    assert_eq!(
        s.request("GET", "/data/orders", "", key, 200)?,
        r#"{"data":[],"next_cursor":"LTE="}"#
    );
    let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
    for method in ["POST", "DELETE"] {
        assert!(log
            .lines()
            .any(|l| l == format!("OUTCOME\t{method}\t/order\tintent-1\t{ID}\t200")));
    }
    drop(s);
    let mut state = State::open(&snapshot, &Domain::default()).map_err(|e| format!("{e:?}"))?;
    let item = state.orders.values_mut().next().ok_or("missing order")?;
    assert!(item.status == Status::Canceled);
    item.status = Status::Matched;
    item.size_matched = item.order.taker_amount;
    state.persist().map_err(|e| format!("{e:?}"))?;
    let s = Server::start(&dir.0, false)?;
    assert_eq!(
        s.request("DELETE", "/order", &cancel, key, 200)?,
        format!(r#"{{"canceled":[],"not_canceled":{{"{ID}":"already canceled or matched"}}}}"#)
    );
    let matched = s.request("GET", &path, "", key, 200)?;
    assert!(matched.contains(r#""status":"MATCHED""#));
    assert!(matched.contains(r#""size_matched":"10.000000""#));
    Ok(())
}

#[test]
fn framed_requests_reload_and_failed_snapshot() -> TestResult {
    let path = std::env::temp_dir().join(format!("pm-framed-{}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = Temp(path);
    let snapshot = dir.0.join("snapshot");
    let run = || -> pm_mock_exchange::Result<()> {
        let mut state = State::init(&snapshot, &Domain::default())?;
        let request = |method: &str, path: &str, body: &str| {
            let wire=format!("{method} {path} HTTP/1.1\r\npOlY-Api-keY: {CREDENTIAL}\r\nx-pm-intent: intent-1\r\nContent-Length: {}\r\n\r\n{body}",body.len());
            http::parse(&mut wire.as_bytes())
        };
        let mut post = request("POST", "/order", &envelope())?;
        let domain = Domain::default();
        assert_eq!(post.intent.as_deref(), Some("intent-1"));
        for key in [None, Some("wrong".into())] {
            post.credential = key;
            assert!(matches!(
                api::handle(&post, &mut state, &domain, &mut Default::default()),
                Err(Error::Auth)
            ));
        }
        post.credential = Some(CREDENTIAL.into());
        let accepted = api::handle(&post, &mut state, &domain, &mut Default::default())?;
        assert_eq!(accepted.hash.as_deref(), Some(ID));
        let mut wire = Vec::new();
        http::write(&mut wire, &accepted)?;
        assert!(wire.starts_with(b"HTTP/1.1 200 OK\r\n"));
        let mut state = State::open(&snapshot, &Domain::default())?;
        assert!(matches!(
            api::handle(&post, &mut state, &domain, &mut Default::default()),
            Err(Error::Duplicate(_))
        ));
        let list = request("GET", "/data/orders", "")?;
        let listed = api::handle(&list, &mut state, &domain, &mut Default::default())?;
        assert!(String::from_utf8_lossy(&listed.body).contains(ID));
        let cancel = request("DELETE", "/order", &format!(r#"{{"orderID":"{ID}"}}"#))?;
        state.path = dir.0.join("absent/snapshot");
        assert!(matches!(
            api::handle(&cancel, &mut state, &domain, &mut Default::default()),
            Err(Error::Snapshot(_, _))
        ));
        assert!(state.orders.values().all(|s| s.status == Status::Live));
        state.path = snapshot.clone();
        api::handle(&cancel, &mut state, &domain, &mut Default::default())?;
        state.reload(&domain)?;
        assert!(state.orders.values().all(|s| s.status == Status::Canceled));
        assert!(
            http::parse(&mut &b"POST /order HTTP/1.1\r\nContent-Length: 65537\r\n\r\n"[..])
                .is_err()
        );
        assert!(request("POST", "/order", &"a".repeat(65537)).is_err());
        let chunked = b"POST /order HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert!(http::parse(&mut &chunked[..]).is_err());
        let partial = b"POST /order HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc";
        assert!(http::parse(&mut &partial[..]).is_err());

        let unknown = request("GET", "/no-such-route", "")?;
        assert_eq!(
            api::handle(&unknown, &mut state, &domain, &mut Default::default())?.status,
            404
        );

        let corrupt = dir.0.join("corrupt");
        fs::write(&corrupt, b"not-a-header\n")?;
        assert!(State::open(&corrupt, &domain).is_err());
        assert_eq!(fs::read(&corrupt)?, b"not-a-header\n");
        Ok(())
    };
    run().map_err(|e| format!("{e:?}").into())
}

impl Temp {
    fn new(label: &str) -> TestResult<Self> {
        let path = std::env::temp_dir().join(format!("pm-{label}-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

#[test]
fn snapshot_rejects_corruption_and_lost_state() -> TestResult {
    use sha3::{Digest, Keccak256};
    let dir = Temp::new("corruption")?;
    let path = dir.0.join("snapshot");
    let domain = Domain::default();
    let mut state = State::init(&path, &domain).map_err(|e| format!("{e:?}"))?;
    let mut request = http::Request {
        method: "POST".into(),
        path: "/order".into(),
        credential: Some(CREDENTIAL.into()),
        intent: None,
        owner: None,
        body: envelope().into_bytes(),
    };
    api::handle(&request, &mut state, &domain, &mut Default::default())
        .map_err(|e| format!("{e:?}"))?;
    request.method = "DELETE".into();
    request.body = format!(r#"{{"orderID":"{ID}"}}"#).into_bytes();
    api::handle(&request, &mut state, &domain, &mut Default::default())
        .map_err(|e| format!("{e:?}"))?;
    let valid = fs::read_to_string(&path)?;
    let (payload, _) = valid.rsplit_once("end\t").ok_or("missing trailer")?;
    let row = payload
        .lines()
        .find(|l| l.starts_with(ID))
        .ok_or("missing order")?;
    let salt = row.split('\t').nth(1).ok_or("missing salt")?;
    let changed_salt = payload.replacen(salt, &format!("0x{:064x}", 42), 1);
    let seal = |s: &str, count: usize| {
        format!("{s}end\t{count}\t0x{:x}\n", Keccak256::digest(s.as_bytes()))
    };
    let book = payload
        .lines()
        .find(|l| l.starts_with("book\t"))
        .ok_or("missing book")?;
    // Strings end with a closing quote and json::quote escapes tabs. Other columns
    // contain only numbers, hex or fixed tokens, so no valid payload contains raw "end\t".
    for time in ["", "\t123"] {
        let (legacy, _) = row.rsplit_once("\t\"GTC\"").ok_or("missing order type")?;
        let legacy = legacy
            .strip_suffix('\t')
            .ok_or("missing empty accept-time")?;
        fs::write(
            &path,
            seal(&payload.replace(row, &format!("{legacy}{time}")), 1),
        )?;
        let old = State::open(&path, &domain).map_err(|e| format!("{e:?}"))?;
        let stored = old.orders.values().next().ok_or("missing legacy order")?;
        assert_eq!(
            stored.accepted_at,
            if time.is_empty() { None } else { Some(123) }
        );
        assert!(stored.market.is_empty() && stored.order_type.is_empty());
    }
    for (case, broken) in [
        ("header only", "pm-mock-exchange-v2\n".into()),
        (
            "truncated before orders",
            "pm-mock-exchange-v2\nposts\t1\n".into(),
        ),
        ("missing trailer", payload.into()),
        ("changed signed field", seal(&changed_salt, 1)),
        ("changed status", valid.replace("CANCELED", "LIVE")),
        ("duplicate order", seal(&format!("{payload}{row}\n"), 1)),
        (
            "unknown status",
            seal(&payload.replace("CANCELED", "DONE"), 1),
        ),
        (
            "too few posts",
            seal(&payload.replace("posts\t1", "posts\t0"), 1),
        ),
        ("duplicate book", seal(&format!("{payload}{book}\n"), 1)),
        ("bad count", seal(payload, 2)),
        (
            "bad header",
            seal(&payload.replace("exchange-v2", "exchange-v1"), 1),
        ),
        (
            "bad book",
            seal(&payload.replace("10.000000\t1\n", "10.000000\t2\n"), 1),
        ),
    ] {
        fs::write(&path, &broken)?;
        assert!(State::open(&path, &domain).is_err(), "{case}");
        assert!(State::init(&path, &domain).is_err(), "{case}");
        assert_eq!(fs::read_to_string(&path)?, broken, "{case}");
    }
    fs::remove_file(&path)?;
    assert!(State::open(&path, &domain).is_err());
    assert!(State::init(&path, &domain).is_err());
    assert!(!path.exists());
    Ok(())
}

#[test]
fn book_and_posts_ignore_intent() -> TestResult {
    let dir = Temp::new("book")?;
    let path = dir.0.join("snapshot");
    let domain = Domain::default();
    let mut state = State::init(&path, &domain).map_err(|e| format!("{e:?}"))?;
    let mut hashes = std::collections::BTreeSet::new();
    for (salt, header) in [(1, ""), (2, "X-Pm-Intent: spoofed\r\n")] {
        let body = envelope()
            .replace("123456789012345,", &format!("{salt},"))
            .replace("5500000", if salt == 1 { "5500000" } else { "5500001" });
        let wire = format!("POST /order HTTP/1.1\r\n{header}POLY-API-KEY: {CREDENTIAL}\r\nContent-Length: {}\r\n\r\n{body}",body.len());
        let res = http::parse(&mut wire.as_bytes())
            .and_then(|req| api::handle(&req, &mut state, &domain, &mut Default::default()))
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(res.status, 200);
        assert!(hashes.insert(res.hash.ok_or("missing hash")?));
    }
    let snapshot = fs::read_to_string(&path)?;
    assert!(snapshot.contains("\nposts\t2\n"));
    assert!(snapshot.lines().any(|l| l == "book\t12345678900000000000000000000000000000000000000000000000000000000000000000001\tBUY\t0.550000\t10.000000\t2"));
    let state = State::open(&path, &domain).map_err(|e| format!("{e:?}"))?;
    assert_eq!(state.orders.len(), 2);
    Ok(())
}

fn check_timeout(label: &str, partial: &[u8], attempt: &str) -> TestResult {
    let dir = Temp::new(label)?;
    let body = partial.starts_with(b"Content-Length");
    let (idle, read) = if body {
        ("600", "1000")
    } else {
        ("200", "2000")
    };
    let server = Server::with_timeouts(&dir.0, true, binary(), idle, read)?;
    let mut stalled = TcpStream::connect(server.addr)?;
    if body {
        stalled.write_all(b"POST /order HTTP/1.1\r\n")?;
        std::thread::sleep(Duration::from_millis(350));
    }
    stalled.write_all(partial)?;
    let start = std::time::Instant::now();
    server.request("GET", "/data/orders", "", Some(CREDENTIAL), 200)?;
    let elapsed = start.elapsed().as_millis();
    let bounds = if body { 850..1750 } else { 120..1200 };
    assert!(bounds.contains(&elapsed), "{label}: {elapsed} ms");
    stalled.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut response = String::new();
    stalled.read_to_string(&mut response)?;
    assert!(response.starts_with("HTTP/1.1 "));
    let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
    assert!(log.starts_with(attempt), "{log}");
    let state =
        State::open(&dir.0.join("snapshot"), &Domain::default()).map_err(|e| format!("{e:?}"))?;
    assert_eq!(state.posts, u64::from(body));
    drop(stalled);
    Ok(())
}

#[test]
fn idle_client_expires() -> TestResult {
    check_timeout("idle", b"", "ATTEMPT\t-\t-\t-\n")
}

#[test]
fn short_body_expires() -> TestResult {
    check_timeout(
        "short",
        b"Content-Length: 10\r\n\r\na",
        "ATTEMPT\tPOST\t/order\t-\n",
    )
}

fn official_buy_socket(server: &Server) -> TestResult<TcpStream> {
    let mut socket = TcpStream::connect(server.addr)?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    let body = envelope();
    write!(socket, "POST /order HTTP/1.1\r\nPOLY-API-KEY: {CREDENTIAL}\r\nX-Pm-Intent: intent-1\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
    Ok(socket)
}

#[test]
fn official_buy_outcome_at_status_line() -> TestResult {
    let dir = Temp::new("status-line")?;
    let server = Server::start(&dir.0, true)?;
    let mut socket = official_buy_socket(&server)?;
    const EXPECTED: &[u8] = b"HTTP/1.1 200 OK\r\n";
    let mut line = [0; EXPECTED.len()];
    socket.read_exact(&mut line)?;
    assert_eq!(&line, EXPECTED);
    let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
    let outcome = format!("OUTCOME\tPOST\t/order\tintent-1\t{ID}\t200");
    assert!(log.lines().any(|line| line == outcome), "{log}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn failed_outcome_append_prevents_acknowledgement() -> TestResult {
    let dir = Temp::new("outcome-limit")?;
    let server = Server::start_with(&dir.0, true, limited_command())?;
    let log = dir.0.join("request-log.txt");
    let attempt = b"ATTEMPT\tPOST\t/order\tintent-1\n";
    // The snapshot fits under this per-file limit. Only the log starts
    // almost full, with exactly enough space for the ATTEMPT record.
    let padding = FILE_LIMIT_BYTES - attempt.len();
    fs::File::create(&log)?.set_len(u64::try_from(padding)?)?;
    let mut socket = official_buy_socket(&server)?;
    let mut reply = String::new();
    socket.read_to_string(&mut reply)?;
    assert!(
        reply.is_empty(),
        "response began before OUTCOME: {reply}; log bytes={}",
        log.metadata()?.len()
    );
    assert_eq!(fs::read(log)?.get(padding..), Some(attempt.as_slice()));
    assert!(fs::read_to_string(dir.0.join("snapshot"))?.contains(ID));
    Ok(())
}

#[cfg(unix)]
#[test]
fn acknowledged_posts_survive_sigkill() -> TestResult {
    use std::{
        io,
        sync::mpsc,
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };
    // A complete 200 status line counts even when the kill interrupts the body.
    fn post(addr: SocketAddrV4, salt: u64) -> io::Result<bool> {
        let mut stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        let body = envelope().replace("123456789012345,", &format!("{salt},"));
        write!(stream,"POST /order HTTP/1.1\r\nPOLY-API-KEY: {CREDENTIAL}\r\nX-Pm-Intent: {salt}\r\nContent-Length: {}\r\n\r\n{body}",body.len())?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Ok(line == "HTTP/1.1 200 OK\r\n")
    }
    let dir = Temp::new("kill")?;
    let snapshot = dir.0.join("snapshot");
    let mut server = Server::start(&dir.0, true)?;
    let seed = fs::read(&snapshot)?;
    let old = dir.0.join("original-inode");
    fs::hard_link(&snapshot, &old)?;
    let mut acknowledged = Vec::new();
    for round in 0..60u64 {
        let first = round.saturating_mul(2);
        let addr = server.addr;
        let (ready, rx) = mpsc::channel();
        let client = thread::spawn(move || -> io::Result<Vec<u64>> {
            if !post(addr, first)? {
                return Err(io::Error::other("first post did not receive 200"));
            }
            let mut seen = vec![first];
            ready.send(()).map_err(io::Error::other)?;
            let next = first.saturating_add(1);
            if post(addr, next).unwrap_or(false) {
                seen.push(next);
            }
            Ok(seen)
        });
        rx.recv_timeout(Duration::from_secs(5))?;
        let jitter = SystemTime::now().duration_since(UNIX_EPOCH)?.subsec_nanos() % 8000;
        thread::sleep(Duration::from_micros(u64::from(jitter)));
        server.child.kill()?;
        server.child.wait()?;
        acknowledged.extend(client.join().map_err(|_| "POST thread failed")??);
        drop(server);
        server = Server::start(&dir.0, false)?;
        let state = State::open(&snapshot, &Domain::default()).map_err(|e| format!("{e:?}"))?;
        let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
        for salt in &acknowledged {
            let mut word = [0; 32];
            word.split_at_mut(24).1.copy_from_slice(&salt.to_be_bytes());
            let (id, _) = state
                .orders
                .iter()
                .find(|(_, s)| s.order.salt == word)
                .ok_or("acknowledged order missing after restart")?;
            let hash: String = id.iter().map(|b| format!("{b:02x}")).collect();
            let outcome = format!("OUTCOME\tPOST\t/order\t{salt}\t0x{hash}\t200");
            assert!(log.lines().any(|l| l == outcome));
        }
        assert_eq!(fs::read(&old)?, seed, "snapshot overwritten in place");
    }
    Ok(())
}

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pm-mock-exchange"))
}

// Linux /bin/sh uses 512-byte blocks. Apple's /bin/sh uses 1024 even in
// POSIX mode; keep the injected resource limit identical on both hosts.
const FILE_LIMIT_BYTES: usize = 65_536;
const SHELL_BLOCK_BYTES: usize = if cfg!(target_os = "macos") { 1024 } else { 512 };
fn limited_command() -> Command {
    let mut command = Command::new("sh");
    command
        .args(["-c", r#"ulimit -f "$0" && exec "$@""#])
        .arg((FILE_LIMIT_BYTES / SHELL_BLOCK_BYTES).to_string())
        .arg(env!("CARGO_BIN_EXE_pm-mock-exchange"));
    command
}

#[test]
fn failed_attempt_prevents_post() -> TestResult {
    let dir = Temp::new("attempt-limit")?;
    let server = Server::start_with(&dir.0, true, limited_command())?;
    fs::File::create(dir.0.join("request-log.txt"))?.set_len(u64::try_from(FILE_LIMIT_BYTES)?)?;
    let snapshot = dir.0.join("snapshot");
    let before = fs::read(&snapshot)?;
    let mut reply = String::new();
    official_buy_socket(&server)?.read_to_string(&mut reply)?;
    assert!(
        reply.is_empty(),
        "response began before ATTEMPT: {reply}; log bytes={}",
        dir.0.join("request-log.txt").metadata()?.len()
    );
    assert_eq!(fs::read(snapshot)?, before);
    Ok(())
}

#[test]
fn state_has_one_serving_process() -> TestResult {
    let dir = Temp::new("flock")?;
    let first = Server::start(&dir.0, true)?;
    first.request("POST", "/order", &envelope(), Some(CREDENTIAL), 200)?;
    let snapshot = dir.0.join("snapshot");
    let before = fs::read(&snapshot)?;
    assert_eq!(
        refused_start(&dir.0, "200", "200", 1)?,
        "state locked by another mock\n"
    );
    assert_eq!(fs::read(snapshot)?, before);
    assert!(first
        .request("GET", "/data/orders", "", Some(CREDENTIAL), 200)?
        .contains(ID));
    Ok(())
}

#[test]
fn init_refuses_corrupt_snapshot() -> TestResult {
    let dir = Temp::new("init-corrupt")?;
    let path = dir.0.join("snapshot");
    fs::write(&path, b"corrupt")?;
    refused_start(&dir.0, "200", "200", 1)?;
    assert_eq!(fs::read(path)?, b"corrupt");
    Ok(())
}

fn refused_start(dir: &Path, idle: &str, read: &str, code: i32) -> TestResult<String> {
    let mut child = binary()
        .args([
            "--init",
            "--bind",
            "127.0.0.1:0",
            "--idle-timeout-ms",
            idle,
            "--read-timeout-ms",
            read,
            "--state",
        ])
        .arg(dir.join("snapshot"))
        .arg("--log")
        .arg(dir.join("request-log.txt"))
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let start = std::time::Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(3) {
            child.kill()?;
            child.wait()?;
            return Err("second process did not refuse startup".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(code));
    assert!(output.stdout.is_empty(), "unexpected listener address");
    Ok(String::from_utf8(output.stderr)?)
}

#[test]
fn zero_timeout_refuses_startup() -> TestResult {
    let dir = Temp::new("zero-timeout")?;
    for (idle, read) in [("0", "200"), ("200", "0")] {
        refused_start(&dir.0, idle, read, 2)?;
        assert!(!dir.0.join("snapshot").exists());
    }
    Ok(())
}

#[test]
fn trickling_headers_cannot_extend_the_deadline() -> TestResult {
    let dir = Temp::new("trickle")?;
    let server = Server::with_timeouts(&dir.0, true, binary(), "500", "500")?;
    let mut slow = TcpStream::connect(server.addr)?;
    slow.write_all(b"G")?;
    std::thread::scope(|scope| -> TestResult {
        scope.spawn(move || {
            for byte in b"ET /data" {
                std::thread::sleep(Duration::from_millis(380));
                if slow.write_all(&[*byte]).is_err() {
                    break;
                }
            }
        });
        let start = std::time::Instant::now();
        server.request("GET", "/data/orders", "", Some(CREDENTIAL), 200)?;
        assert!(start.elapsed() < Duration::from_millis(1600));
        Ok(())
    })
}

#[test]
fn sell_economics_and_envelope_survive_restart() -> TestResult {
    let dir = Temp::new("sell")?;
    let s = Server::start(&dir.0, true)?;
    let key = Some(CREDENTIAL);
    for amount in ["5500000", "10000000"] {
        s.request(
            "POST",
            "/order",
            &envelope().replace(&format!(r#""{amount}""#), r#""0""#),
            key,
            400,
        )?;
    }
    let sell = envelope()
        .replace("BUY", "SELL")
        .replace(r#""signer":"0x53401B8A"#, r#""signer":"0x13401B8A"#)
        .replace("GTC", "GTD")
        .replace("\"expiration\":\"0\"", "\"expiration\":\"123\"")
        .replace("\"owner\":", "\"market\":\"example\",\"owner\":");
    let ack = s.request("POST", "/order", &sell, key, 200)?;
    let id = ack
        .split('"')
        .find(|s| s.starts_with("0x"))
        .ok_or("missing SELL id")?;
    assert!(s
        .request("GET", &format!("/data/order/{id}"), "", key, 200)?
        .contains(r#""maker_address":"0x53401b8a61e03c52c0122a50bcdeba8092af8fb1""#));
    assert!(fs::read_to_string(dir.0.join("snapshot"))?.contains("\tSELL\t1.818181\t5.500000\t1\n"));
    drop(s);
    let s = Server::start(&dir.0, false)?;
    let list = s.request("GET", "/data/orders", "", key, 200)?;
    for field in [
        r#""expiration":"123""#,
        r#""order_type":"GTD""#,
        r#""market":"example""#,
        r#""side":"SELL""#,
        r#""price":"1.818181""#,
        r#""original_size":"5.500000""#,
    ] {
        assert!(list.contains(field), "{list}");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn trace_mock_fsync() -> TestResult {
    if std::env::var_os("PM_MOCK_TRACE_CHILD").is_some() {
        let dir = Temp::new("trace-fsync")?;
        let s = Server::start(&dir.0, true)?;
        s.request("POST", "/order", &envelope(), Some(CREDENTIAL), 200)?;
        s.request(
            "DELETE",
            "/order",
            &format!(r#"{{"orderID":"{ID}"}}"#),
            Some(CREDENTIAL),
            200,
        )?;
        return Ok(());
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/trace_mock_fsync.sh");
    assert!(Command::new(script)
        .arg(std::env::current_exe()?)
        .status()?
        .success());
    Ok(())
}

#[cfg(unix)]
#[test]
fn snapshot_error_exits_after_500() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    struct Restore<'a>(&'a Path, fs::Permissions);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            let _ = fs::set_permissions(self.0, self.1.clone());
        }
    }
    let dir = Temp::new("snapshot-fatal")?;
    let mut s = Server::start(&dir.0, true)?;
    s.request("POST", "/order", &envelope(), Some(CREDENTIAL), 200)?;
    let _restore = Restore(&dir.0, fs::metadata(&dir.0)?.permissions());
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o555))?;
    s.request(
        "POST",
        "/order",
        &envelope().replace("123456789012345,", "2,"),
        Some(CREDENTIAL),
        500,
    )?;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = s.child.try_wait()? {
            assert!(!status.success());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "mock kept serving after snapshot failure"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn slow_list_reader_expires() -> TestResult {
    let dir = Temp::new("slow-list")?;
    let s = Server::start(&dir.0, true)?;
    s.request("POST", "/order", &envelope(), Some(CREDENTIAL), 200)?;
    drop(s);
    // Seed a response larger than the TCP send queue in one snapshot replacement.
    let mut state =
        State::open(&dir.0.join("snapshot"), &Domain::default()).map_err(|e| format!("{e:?}"))?;
    state
        .orders
        .values_mut()
        .next()
        .ok_or("missing seed order")?
        .owner = "x".repeat(8 * 1024 * 1024);
    state.persist().map_err(|e| format!("{e:?}"))?;
    drop(state);
    let s = Server::with_timeouts(&dir.0, false, binary(), "500", "500")?;
    // Python exposes SO_RCVBUF before connect, so the tiny advertised window
    // is in effect before the server sends its first byte.
    let status = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import socket, sys, time
addr = ("127.0.0.1", int(sys.argv[1]))
def request(path):
    return f"GET {path} HTTP/1.1\r\nPOLY-API-KEY: {sys.argv[2]}\r\n\r\n".encode()
with socket.socket() as slow:
    slow.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 2048)
    slow.connect(addr)
    slow.sendall(request("/data/orders"))
    slow.settimeout(3)
    assert slow.recv(128, socket.MSG_PEEK).startswith(b"HTTP")
    time.sleep(1.2)
    with socket.create_connection(addr, timeout=2) as probe:
        probe.sendall(request("/data/order/0x" + "0" * 64))
        assert probe.makefile("rb").readline().startswith(b"HTTP/1.1 404 ")
"#,
        )
        .arg(s.addr.port().to_string())
        .arg(CREDENTIAL)
        .status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn market_uses_condition_id_when_omitted_and_preserves_explicit_value() -> TestResult {
    let path = std::env::temp_dir().join(format!("pm-market-{}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = Temp(path);
    let s = Server::start(&dir.0, true)?;
    let fallback = api::FAKE_CONDITION_ID;
    let digits = fallback
        .strip_prefix("0x")
        .ok_or("missing condition ID prefix")?;
    assert_eq!(digits.len(), 64);
    assert!(digits.bytes().all(|b| b.is_ascii_hexdigit()));
    for (post, expected) in [
        (envelope(), fallback),
        (
            envelope()
                .replace("123456789012345", "42")
                .replace(r#""owner":"#, r#""market":"custom","owner":"#),
            "custom",
        ),
    ] {
        let ack = s.request("POST", "/order", &post, Some(CREDENTIAL), 200)?;
        let id = ack
            .split('"')
            .find(|s| s.starts_with("0x"))
            .ok_or("missing order ID")?;
        let open = s.request(
            "GET",
            &format!("/data/order/{id}"),
            "",
            Some(CREDENTIAL),
            200,
        )?;
        assert!(open.contains(&format!(r#""market":"{expected}""#)));
        assert!(!open.contains(r#""market":"12345678900000000000000000000000000000000000000000000000000000000000000000001""#));
    }
    Ok(())
}
