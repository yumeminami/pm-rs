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
const ID: &str = "0x962c97b18bea292cc94b9479272aa74fb59a905e84a621a40eb339131e9fb6ba";
fn envelope() -> String {
    let maker = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
    let zero = "0".repeat(64);
    format!(
        r#"{{"order":{{"salt":479249096354,"maker":"{maker}","signer":"{maker}","tokenId":"1234","makerAmount":"100000000","takerAmount":"50000000","side":"BUY","expiration":"0","signatureType":0,"timestamp":"1710000000000","metadata":"0x{zero}","builder":"0x{zero}","signature":"0x00"}},"owner":"tester","orderType":"GTC"}}"#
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
    fn start(dir: &Path) -> TestResult<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pm-mock-exchange"))
            .args(["--bind", "127.0.0.1:0", "--state"])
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
    let s = Server::start(&dir.0)?;
    let key = Some(CREDENTIAL);
    let post = envelope();
    for bad in [None, Some("wrong")] {
        s.request("POST", "/order", &post, bad, 401)?;
    }
    s.request(
        "POST",
        "/order",
        &post.replace("\"signatureType\":0", "\"signatureType\":3"),
        key,
        400,
    )?;
    assert_eq!(fs::read_to_string(&snapshot)?.lines().count(), 1);
    let got = s.request("POST", "/order", &post, key, 200)?;
    assert_eq!(
        got,
        format!(r#"{{"success":true,"orderID":"{ID}","status":"live"}}"#)
    );
    assert!(fs::read_to_string(&snapshot)?.contains(ID));
    drop(s);
    let s = Server::start(&dir.0)?;
    let path = format!("/data/order/{ID}");
    let open = s.request("GET", &path, "", key, 200)?;
    for field in [
        r#""asset_id":"1234""#,
        r#""side":"BUY""#,
        r#""price":"2.000000""#,
        r#""original_size":"50.000000""#,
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
    assert_eq!(fs::read_to_string(&snapshot)?.lines().count(), 2);
    s.request("GET", "/data/order/nope", "", key, 400)?;
    let unknown = format!("0x{}", "0".repeat(64));
    assert_eq!(
        s.request("GET", &format!("/data/order/{unknown}"), "", key, 404)?,
        r#"{"error":"Order not found"}"#
    );
    let cancel = format!(r#"{{"orderID":"{ID}"}}"#);
    s.request("DELETE", "/order", &cancel, key, 200)?;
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
            .any(|l| l == format!("{method}\t/order\tintent-1\t{ID}\t200")));
    }
    drop(s);
    let mut state = State::open(&snapshot).map_err(|e| format!("{e:?}"))?;
    let item = state.orders.values_mut().next().ok_or("missing order")?;
    assert!(item.status == Status::Canceled);
    item.status = Status::Matched;
    item.size_matched = item.order.taker_amount;
    state.persist().map_err(|e| format!("{e:?}"))?;
    let s = Server::start(&dir.0)?;
    s.request("DELETE", "/order", &cancel, key, 200)?;
    let matched = s.request("GET", &path, "", key, 200)?;
    assert!(matched.contains(r#""status":"MATCHED""#));
    assert!(matched.contains(r#""size_matched":"50.000000""#));
    Ok(())
}

#[test]
fn framed_requests_reload_and_failed_snapshot() -> TestResult {
    let path = std::env::temp_dir().join(format!("pm-framed-{}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = Temp(path);
    let snapshot = dir.0.join("snapshot");
    let run = || -> pm_mock_exchange::Result<()> {
        let mut state = State::open(&snapshot)?;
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
                api::handle(&post, &mut state, &domain),
                Err(Error::Auth)
            ));
        }
        post.credential = Some(CREDENTIAL.into());
        let accepted = api::handle(&post, &mut state, &domain)?;
        assert_eq!(accepted.hash.as_deref(), Some(ID));
        let mut wire = Vec::new();
        http::write(&mut wire, &accepted)?;
        assert!(wire.starts_with(b"HTTP/1.1 200 OK\r\n"));
        let mut state = State::open(&snapshot)?;
        assert!(matches!(
            api::handle(&post, &mut state, &domain),
            Err(Error::Duplicate(_))
        ));
        let list = request("GET", "/data/orders", "")?;
        let listed = api::handle(&list, &mut state, &domain)?;
        assert!(String::from_utf8_lossy(&listed.body).contains(ID));
        let cancel = request("DELETE", "/order", &format!(r#"{{"orderID":"{ID}"}}"#))?;
        state.path = dir.0.join("absent/snapshot");
        assert!(matches!(
            api::handle(&cancel, &mut state, &domain),
            Err(Error::Snapshot(_, _))
        ));
        assert!(state.orders.values().all(|s| s.status == Status::Live));
        state.path = snapshot.clone();
        api::handle(&cancel, &mut state, &domain)?;
        state.reload()?;
        assert!(state.orders.values().all(|s| s.status == Status::Canceled));
        assert!(
            http::parse(&mut &b"POST /order HTTP/1.1\r\nContent-Length: 65537\r\n\r\n"[..])
                .is_err()
        );
        Ok(())
    };
    run().map_err(|e| format!("{e:?}").into())
}
