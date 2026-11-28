//! Public-clock transport contract, bounded failures and origin restrictions.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
use pm_venue::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

fn read(status: u16, body: String, delay: u64) -> TimeRead {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let started = Instant::now();
        let (mut socket, _) = loop {
            match listener.accept() {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(started.elapsed() < Duration::from_secs(3), "accept timeout");
                    thread::sleep(Duration::from_millis(1));
                }
                ready => break ready,
            }
        }
        .unwrap();
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        assert_eq!(first, "GET /time HTTP/1.1\r\n");
        let mut headers = String::new();
        for _ in 0..32 {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            headers.push_str(&line.to_lowercase());
        }
        assert!(headers.contains("cache-control: no-cache, no-store"));
        assert!(!headers.contains("poly_"));
        assert!(!headers.contains("authorization:"));
        thread::sleep(Duration::from_millis(delay));
        let _=write!(socket,"HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\nLocation: http://127.0.0.1:1/never\r\n\r\n{body}",body.len());
    });
    let client = TimeClient::new(&origin).unwrap();
    let result = client.read().unwrap();
    let qualified = result.observation.sample(client.binding()).unwrap();
    assert_eq!(qualified.is_ok(), result.lease.is_some());
    worker.join().unwrap();
    result
}
#[test]
fn exact_public_request_qualifies_and_lease_is_origin_bound() {
    let seconds = wall_time_ns().unwrap() / pm_clock::SECOND;
    let read = read(200, seconds.to_string(), 0);
    let lease = read.lease.unwrap();
    let bounds = lease.bounds().unwrap();
    assert!(
        bounds.lower_ns <= (seconds + 1) * pm_clock::SECOND
            && bounds.upper_ns >= seconds * pm_clock::SECOND
    );
    assert_eq!(lease.provider(), read.observation.provider);
    assert_eq!(read.observation.seconds, Some(seconds));
    assert!(lease.timestamp().unwrap().abs_diff(seconds) <= 2);
}
#[test]
fn malformed_redirect_oversized_skew_and_slow_responses_never_qualify() {
    for body in [
        "",
        "null",
        "-1",
        "0",
        "1.2",
        "1e9",
        "\"1790000000\"",
        "[]",
        "{\"secret\":\"CANARY\"}",
        "9223372036854775808",
    ] {
        let read = read(200, body.into(), 0);
        assert!(read.lease.is_none());
        assert_eq!(read.observation.fault, Some(TimeFault::Encoding));
        assert!(!serde_json::to_string(&read.observation)
            .unwrap()
            .contains("CANARY"));
    }
    assert_eq!(
        read(302, "CANARY".into(), 0).observation.fault,
        Some(TimeFault::Http)
    );
    assert_eq!(
        read(200, "1".repeat(65), 0).observation.fault,
        Some(TimeFault::Bound)
    );
    let seconds = wall_time_ns().unwrap() / pm_clock::SECOND;
    assert!(read(200, (seconds + 20).to_string(), 0).lease.is_none());
    assert!(read(200, seconds.to_string(), 2100).lease.is_none());
}
#[test]
fn public_origin_is_restricted_and_policy_is_self_validating() {
    for origin in [
        "http://example.com",
        "https://example.com",
        "https://clob.polymarket.com:444",
        "https://clob.polymarket.com/time",
        "https://user:secret@clob.polymarket.com",
        "https://clob.polymarket.com/?api_key=CANARY",
    ] {
        assert!(TimeClient::new(origin).is_err());
    }
    let mut binding = TimeBinding::new("https://clob.polymarket.com").unwrap();
    binding.validate().unwrap();
    binding.version = 2;
    assert!(binding.validate().is_err());
}
