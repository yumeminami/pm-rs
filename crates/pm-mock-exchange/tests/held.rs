//! Check that closed clients release held mutation replies on Linux.
#![cfg(target_os = "linux")]
#![allow(clippy::panic_in_result_fn)]
use pm_mock_exchange::auth::CREDENTIAL;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{SocketAddrV4, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn envelope(salt: usize) -> String {
    let maker = "0x53401B8A61e03C52c0122a50bcDeBa8092af8Fb1";
    let zero = "0".repeat(64);
    format!(
        r#"{{"order":{{"salt":{salt},"maker":"{maker}","signer":"{maker}","tokenId":"12345678900000000000000000000000000000000000000000000000000000000000000000001","makerAmount":"5500000","takerAmount":"10000000","side":"BUY","expiration":"0","signatureType":0,"timestamp":"1700000000000","metadata":"0x{zero}","builder":"0x{zero}","signature":"0x00"}},"owner":"tester","orderType":"GTC"}}"#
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
        sock.set_write_timeout(Some(Duration::from_secs(5)))?;
        write!(
            sock,
            "{method} {path} HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )?;
        Ok(sock)
    }
}
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn outcomes(log: &Path) -> TestResult<usize> {
    Ok(fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("OUTCOME\tPOST\t/order\t") && l.ends_with("\t200"))
        .count())
}

fn wait_outcomes(log: &Path, n: usize) -> TestResult {
    let deadline = std::time::Instant::now()
        .checked_add(Duration::from_secs(60))
        .ok_or("deadline")?;
    loop {
        let got = outcomes(log)?;
        if got >= n {
            return Ok(());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "only {got} of {n} held POST outcomes"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn closed_clients_release_held_replies() -> TestResult {
    let path = std::env::temp_dir().join(format!("pm-held-{}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = Temp(path);
    let gate = dir.0.join("gate");
    let server = Server::start(&dir.0, &["--hold-until", gate.to_str().ok_or("gate path")?])?;
    let proc = PathBuf::from(format!("/proc/{}", server.child.id()));
    let counts = || -> TestResult<(usize, usize)> {
        let status = fs::read_to_string(proc.join("status"))?;
        let threads = status
            .lines()
            .find_map(|l| l.strip_prefix("Threads:"))
            .ok_or("missing Threads")?
            .trim()
            .parse()?;
        Ok((threads, fs::read_dir(proc.join("fd"))?.count()))
    };
    let baseline = counts()?;
    let headers = format!("POLY-API-KEY: {CREDENTIAL}\r\n");
    let log = dir.0.join("request-log.txt");
    // Unique POSTs exercise the same held-200 branch as owned DELETEs.
    // The accept queue can fill while earlier POSTs persist; retry after drain.
    for salt in 0..300 {
        loop {
            match server.send("POST", "/order", &envelope(salt), &headers) {
                Ok(sock) => {
                    drop(sock);
                    break;
                }
                Err(_) => {
                    wait_outcomes(&log, salt)?;
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
    wait_outcomes(&log, 300)?;
    assert!(!gate.try_exists()?);
    let deadline = std::time::Instant::now()
        .checked_add(Duration::from_secs(5))
        .ok_or("deadline")?;
    loop {
        let current = counts()?;
        if current == baseline {
            return Ok(());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "(threads, fds): baseline {baseline:?}, last {current:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
