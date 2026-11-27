//! Exercise E2 faults through the loopback binary.
#![allow(clippy::panic_in_result_fn)]
use pm_mock_exchange::auth::CREDENTIAL;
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
    fn start(dir: &Path, flags: &[&str]) -> TestResult<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pm-mock-exchange"))
            .args((!dir.join("snapshot.initialized").try_exists()?).then_some("--init"))
            .args(["--bind", "127.0.0.1:0", "--state"])
            .arg(dir.join("snapshot"))
            .arg("--log")
            .arg(dir.join("request-log.txt"))
            .args(flags)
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
    fn send(&self, method: &str, path: &str, body: &str, headers: &str) -> TestResult<TcpStream> {
        let mut sock = TcpStream::connect(self.addr)?;
        sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(
            sock,
            "{method} {path} HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )?;
        Ok(sock)
    }
    fn request(&self, method: &str, path: &str, body: &str, status: u16) -> TestResult<String> {
        read(self.send(method, path, body, &auth())?, status)
    }
    fn post(&self) -> TestResult<String> {
        self.request("POST", "/order", &envelope(), 200)
    }
    fn get(&self) -> TestResult<String> {
        self.request("GET", &by_hash(), "", 200)
    }
    fn list(&self) -> TestResult<String> {
        self.request("GET", "/data/orders", "", 200)
    }
    fn cancel(&self) -> TestResult<String> {
        self.request("DELETE", "/order", &format!(r#"{{"orderID":"{ID}"}}"#), 200)
    }
}
fn auth() -> String {
    format!("POLY-API-KEY: {CREDENTIAL}\r\n")
}
fn by_hash() -> String {
    format!("/data/order/{ID}")
}
fn read(mut sock: TcpStream, status: u16) -> TestResult<String> {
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
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Temp {
    fn new(name: &str) -> TestResult<Self> {
        let dir = std::env::temp_dir().join(format!("pm-knob-{name}-{}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
    fn start(&self, flags: &[&str]) -> TestResult<Server> {
        Server::start(&self.0, flags)
    }
    fn snapshot(&self) -> TestResult<String> {
        Ok(fs::read_to_string(self.0.join("snapshot"))?)
    }
}
#[test]
fn drop_reply() -> TestResult {
    let dir = Temp::new("drop")?;
    let gate = dir.0.join("gate");
    let s = dir.start(&["--drop-reply", "--hold-until", gate.to_str().ok_or("path")?])?;
    assert_eq!(
        s.request("POST", "/pm-control/apply-pending", "", 200)?,
        "{}"
    );
    let mut sock = s.send("POST", "/order", &envelope(), &auth())?;
    let mut buf = Vec::new();
    sock.read_to_end(&mut buf)?;
    assert!(buf.is_empty());
    assert!(dir.snapshot()?.contains(ID));
    let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
    assert!(log.contains(&format!("DROPPED\tPOST\t/order\t-\t{ID}\t200")));
    assert!(!log.contains("OUTCOME\tPOST\t/order"));
    s.request("POST", "/order", &envelope(), 400)?;
    let mut cancel = s.send(
        "DELETE",
        "/order",
        &format!(r#"{{"orderID":"{ID}"}}"#),
        &auth(),
    )?;
    assert_eq!(cancel.read(&mut [0])?, 0);
    let log = fs::read_to_string(dir.0.join("request-log.txt"))?;
    assert!(log.contains(&format!("DROPPED\tDELETE\t/order\t-\t{ID}\t200")));
    assert!(log.contains(&format!("OUTCOME\tPOST\t/order\t-\t{ID}\t400")));
    Ok(())
}
#[test]
fn hold_until() -> TestResult {
    let dir = Temp::new("hold")?;
    let gate = dir.0.join("gate");
    let s = dir.start(&["--hold-until", gate.to_str().ok_or("path")?])?;
    s.request("POST", "/pm-control/unknown", "", 404)?;
    let mut sock = s.send("POST", "/order", &envelope(), &auth())?;
    sock.set_read_timeout(Some(Duration::from_millis(100)))?;
    assert!(
        matches!(sock.read(&mut [0]), Err(e) if matches!(e.kind(),std::io::ErrorKind::WouldBlock|std::io::ErrorKind::TimedOut))
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !dir.snapshot()?.contains(ID) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(s.get()?.contains(ID));
    assert!(s.list()?.contains(ID));
    assert_eq!(s.request("POST", "/pm-control/catch-up", "", 200)?, "{}");
    assert!(fs::read_to_string(dir.0.join("request-log.txt"))?
        .contains(&format!("OUTCOME\tPOST\t/order\t-\t{ID}\t200")));
    assert!(
        matches!(sock.read(&mut [0]), Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock))
    );
    fs::write(gate, [])?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))?;
    assert!(read(sock, 200)?.contains(ID));
    Ok(())
}
#[test]
fn list_lag() -> TestResult {
    let dir = Temp::new("lag")?;
    let flags = ["--list-lag", "3600"];
    let s = dir.start(&flags)?;
    s.post()?;
    assert!(s.get()?.contains(ID));
    assert!(!s.list()?.contains(ID));
    drop(s);
    let s = dir.start(&flags)?;
    assert!(!s.list()?.contains(ID));
    let path = "/pm-control/catch-up";
    read(s.send("POST", path, "", "")?, 401)?;
    assert!(!s.list()?.contains(ID));
    assert_eq!(s.request("POST", path, "", 200)?, "{}");
    assert!(s.list()?.contains(ID));
    drop(s);
    let s = dir.start(&flags)?;
    assert!(s.list()?.contains(ID));
    Ok(())
}
#[test]
fn fill_during_cancel() -> TestResult {
    let dir = Temp::new("fill")?;
    let s = dir.start(&["--fill-during-cancel"])?;
    s.post()?;
    assert_eq!(
        s.cancel()?,
        format!(r#"{{"canceled":[],"not_canceled":{{"{ID}":"already canceled or matched"}}}}"#)
    );
    drop(s);
    let s = dir.start(&["--fill-during-cancel"])?;
    let matched = s.get()?;
    assert!(matched.contains(r#""status":"MATCHED""#));
    assert!(matched.contains(r#""size_matched":"10.000000""#));
    s.cancel()?;
    assert_eq!(matched, s.get()?);
    Ok(())
}
#[test]
fn get_null() -> TestResult {
    let dir = Temp::new("null")?;
    let s = dir.start(&["--get-null"])?;
    s.request("GET", &by_hash(), "", 404)?;
    s.post()?;
    assert_eq!(s.get()?, "null");
    assert_eq!(s.get()?, "null");
    Ok(())
}
#[test]
fn s5c() -> TestResult {
    for mode in ["404", "null"] {
        let dir = Temp::new("s5c")?;
        let s = dir.start(&["--s5c", mode])?;
        s.post()?;
        assert!(s.list()?.contains(ID));
        if mode == "404" {
            s.request("GET", &by_hash(), "", 404)?;
        } else {
            assert_eq!(s.get()?, "null");
        }
        assert!(s.get()?.contains(ID));
    }
    Ok(())
}
#[test]
fn s5d() -> TestResult {
    let dir = Temp::new("s5d")?;
    let s = dir.start(&["--s5d", "--idle-timeout-ms", "200"])?;
    assert_eq!(s.post()?, r#"{"success":true,"status":"pending"}"#);
    let check_pending = |s: &Server| -> TestResult {
        s.request("GET", &by_hash(), "", 404)?;
        assert!(!s.list()?.contains(ID));
        let pending = dir.snapshot()?;
        assert!(pending.contains("\tPENDING\t"));
        assert!(pending.lines().any(|line| line == "posts\t1"));
        assert!(!pending.lines().any(|line| line.starts_with("book\t")));
        Ok(())
    };
    check_pending(&s)?;
    drop(s);
    let s = dir.start(&["--s5d", "--idle-timeout-ms", "200"])?;
    check_pending(&s)?;
    // A bare connection, a partial header timeout and another POST must leave it hidden.
    drop(TcpStream::connect(s.addr)?);
    let mut partial = TcpStream::connect(s.addr)?;
    partial.set_read_timeout(Some(Duration::from_secs(5)))?;
    partial.write_all(b"GET /data/orders HTTP/1.1\r\n")?;
    read(partial, 400)?;
    check_pending(&s)?;
    s.request("POST", "/order", &envelope(), 400)?;
    s.request("GET", &by_hash(), "", 404)?;
    assert!(!s.list()?.contains(ID));
    assert_eq!(
        s.request("POST", "/pm-control/apply-pending", "", 200)?,
        "{}"
    );
    assert!(s.get()?.contains(r#""status":"LIVE""#));
    assert!(s.list()?.contains(ID));
    let live = dir.snapshot()?;
    assert!(live.contains("\tLIVE\t") && live.contains("\nbook\t"));
    Ok(())
}
#[test]
fn user_scoped_404() -> TestResult {
    let dir = Temp::new("owner")?;
    let s = dir.start(&["--user-scoped-404"])?;
    s.post()?;
    let cancel = format!(r#"{{"orderID":"{ID}"}}"#);
    for owner in ["", "X-Pm-Owner: wrong\r\n"] {
        let headers = auth() + owner;
        assert_eq!(
            read(s.send("DELETE", "/order", &cancel, &headers)?, 404)?,
            r#"{"error":"Order not found"}"#
        );
        assert_eq!(
            read(s.send("GET", &by_hash(), "", &headers)?, 404)?,
            r#"{"error":"Order not found"}"#
        );
        assert!(!read(s.send("GET", "/data/orders", "", &headers)?, 200)?.contains(ID));
    }
    let owner = "X-Pm-Owner: tester\r\n";
    read(
        s.send(
            "DELETE",
            "/order",
            &cancel,
            &format!("POLY-API-KEY: wrong\r\n{owner}"),
        )?,
        401,
    )?;
    for path in [by_hash(), "/data/orders".into()] {
        let owner = "x-PM-owner: tester\r\n";
        read(
            s.send("GET", &path, "", &format!("POLY-API-KEY: wrong\r\n{owner}"))?,
            401,
        )?;
        assert!(read(s.send("GET", &path, "", &(auth() + owner))?, 200)?.contains(ID));
    }
    assert!(
        read(s.send("DELETE", "/order", &cancel, &(auth() + owner))?, 200)?
            .contains(&format!(r#""canceled":["{ID}"]"#))
    );
    Ok(())
}
#[test]
fn invalid_status() -> TestResult {
    let dir = Temp::new("invalid")?;
    let s = dir.start(&["--invalid-status"])?;
    // protocol_samples.md points to order_state_table.md §1.3 for classified HTTP 400 rejections.
    assert_eq!(
        s.request("POST", "/order", &envelope(), 400)?,
        r#"{"errorMsg":"MARKET_NOT_READY"}"#
    );
    assert!(dir.snapshot()?.contains("\nposts\t1\n"));
    assert!(!dir.snapshot()?.contains("\nbook\t"));
    assert!(s.get()?.contains(r#""status":"INVALID""#));
    assert!(!s.list()?.contains(ID));
    assert_eq!(
        s.cancel()?,
        format!(r#"{{"canceled":[],"not_canceled":{{"{ID}":"already canceled or matched"}}}}"#)
    );
    assert!(dir.snapshot()?.contains("\tINVALID\t"));
    Ok(())
}

#[test]
fn partial_fill_during_cancel() -> TestResult {
    let flags = ["--fill-during-cancel-partial"];
    let dir = Temp::new("partial")?;
    let s = dir.start(&flags)?;
    let body = envelope().replace(r#""10000000""#, r#""10000001""#);
    let reply = s.request("POST", "/order", &body, 200)?;
    let id = reply
        .split('"')
        .find(|s| s.starts_with("0x"))
        .ok_or("missing id")?;
    let cancel = format!(r#"{{"orderID":"{id}"}}"#);
    assert!(s
        .request("DELETE", "/order", &cancel, 200)?
        .contains(&format!(r#""canceled":["{id}"]"#)));
    drop(s);
    let s = dir.start(&flags)?;
    let order = s.request("GET", &format!("/data/order/{id}"), "", 200)?;
    assert!(
        order.contains(r#""status":"CANCELED""#) && order.contains(r#""size_matched":"5.000000""#)
    );
    assert!(s
        .request("DELETE", "/order", &cancel, 200)?
        .contains(r#""canceled":[]"#));
    let output = Command::new(env!("CARGO_BIN_EXE_pm-mock-exchange"))
        .args([
            "--bind",
            "127.0.0.1:0",
            "--state",
            "unused",
            "--log",
            "unused",
            "--fill-during-cancel",
            flags[0],
        ])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    Ok(())
}
