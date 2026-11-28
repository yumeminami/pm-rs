//! Real loopback sockets verify the read boundary, independently of its parser.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use pm_feeds::{MarketBinding, MarketClient, MarketFault, BODY_LIMIT};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};
const BODY: &[u8] = include_bytes!("../../../fixtures/market_ctf_5m.json");
fn binding(origin: &str) -> MarketBinding {
    MarketBinding::new(
        origin,
        "7388745",
        "Up",
        pm_types::InstrumentId::from_decimal_str(
            "22821715511662487834940386695816408261083906019864801922965541061008180853324",
        )
        .unwrap()
        .bytes(),
    )
    .unwrap()
}
fn read(status: u16, body: Vec<u8>, delay: Duration) -> pm_feeds::MarketRead {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = MarketClient::new(binding(&format!(
        "http://{}",
        listener.local_addr().unwrap()
    )))
    .unwrap();
    let worker = thread::spawn(move || {
        let began = Instant::now();
        let (mut socket, _) = loop {
            match listener.accept() {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(began.elapsed() < Duration::from_secs(5), "accept watchdog");
                    thread::sleep(Duration::from_millis(1));
                }
                result => break result.unwrap(),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut one = [0];
            socket.read_exact(&mut one).unwrap();
            bytes.extend(one);
            assert!(bytes.len() < 4096);
        }
        let request = String::from_utf8(bytes).unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /markets/7388745 http/1.1\r\n"));
        assert!(request.contains("cache-control: no-cache, no-store"));
        assert!(
            !request.contains("authorization")
                && !request.contains("poly_")
                && !request.contains("cookie")
        );
        thread::sleep(delay);
        let _=write!(socket,"HTTP/1.1 {status} test\r\nContent-Length: {}\r\nLocation: http://127.0.0.1:1/forbidden\r\nConnection: close\r\n\r\n",body.len());
        let _ = socket.write_all(&body);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
    let began = Instant::now();
    let read = client.read().unwrap();
    assert!(began.elapsed() < Duration::from_secs(5));
    worker.join().unwrap();
    read
}
#[test]
fn public_get_preserves_bounded_raw_and_projection_without_credentials() {
    let read = read(200, BODY.to_vec(), Duration::ZERO);
    assert!(read.observation.fault.is_none());
    assert_eq!(read.raw, BODY);
    assert_eq!(read.observation.sha256, pm_codec::sha256(BODY));
    assert_eq!(read.observation.data.unwrap().tick_pips, 10);
}
#[test]
fn schema_http_redirect_and_body_faults_cannot_be_success() {
    for (status, body, fault) in [
        (200, b"null".to_vec(), MarketFault::Parse),
        (404, b"not found".to_vec(), MarketFault::Http),
        (302, b"redirect".to_vec(), MarketFault::Http),
        (200, vec![b'x'; BODY_LIMIT + 1], MarketFault::Bound),
    ] {
        let result = read(status, body.clone(), Duration::ZERO);
        assert_eq!(result.observation.fault, Some(fault));
        assert!(result.observation.data.is_none());
        if fault == MarketFault::Bound {
            assert!(result.raw.is_empty());
        } else {
            assert_eq!(result.raw, body);
        }
    }
}
#[test]
fn silent_peer_is_bounded_by_the_whole_call_deadline() {
    let read = read(200, BODY.to_vec(), Duration::from_millis(3200));
    assert_eq!(read.observation.fault, Some(MarketFault::Transport));
    assert_eq!(read.observation.status, 0);
}
#[test]
fn only_fixed_gamma_or_numeric_loopback_origins_and_canonical_ids_are_allowed() {
    let token = pm_types::InstrumentId::from_decimal_str("1234")
        .unwrap()
        .bytes();
    for origin in [
        "http://gamma-api.polymarket.com",
        "https://gamma-api.polymarket.com:444",
        "https://gamma-api.polymarket.com:65536",
        "https://gamma-api.polymarket.com/markets",
        "https://evil.test",
        "http://localhost:123",
        "http://user@127.0.0.1:123",
        "http://127.0.0.1:123/?x=1",
        "http://127.0.0.1:123/#x",
        "http://127.0.0.1:65536",
        "http://[::1]:65536",
        "http://127.0.0.1:",
    ] {
        assert!(
            MarketBinding::new(origin, "123", "Up", token).is_err(),
            "{origin}"
        );
    }
    for id in ["", "0", "01", "+1", "1/2", "1?x=1", "18446744073709551616"] {
        assert!(MarketBinding::new("https://gamma-api.polymarket.com", id, "Up", token).is_err());
    }
    assert_eq!(
        binding("https://GAMMA-API.POLYMARKET.COM:443/").origin,
        "https://gamma-api.polymarket.com"
    );
}
#[test]
fn lifecycle_connect_cannot_supply_plaintext_results_redirect_or_wait_without_bound() {
    use pm_feeds::{LifecycleClient, LifecycleRequest};
    for mode in ["refused", "redirect", "plaintext", "stall"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = LifecycleClient::with_proxy(
            "https://gamma-api.polymarket.com",
            "https://data-api.polymarket.com",
            Some(&format!("http://{}", listener.local_addr().unwrap())),
        )
        .unwrap();
        let request = if mode == "refused" {
            LifecycleRequest::Discover {
                slug: "btc-updown-5m-300".into(),
            }
        } else {
            LifecycleRequest::Resolve { condition: [3; 32] }
        };
        let host = if mode == "refused" {
            "gamma-api.polymarket.com"
        } else {
            "data-api.polymarket.com"
        };
        let worker = thread::spawn(move || {
            let began = Instant::now();
            let (mut socket, _) = loop {
                match listener.accept() {
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            began.elapsed() < Duration::from_secs(5),
                            "proxy accept watchdog"
                        );
                        thread::sleep(Duration::from_millis(1));
                    }
                    result => break result.unwrap(),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut one = [0];
                socket.read_exact(&mut one).unwrap();
                bytes.extend(one);
                assert!(bytes.len() < 4096);
            }
            let request = String::from_utf8(bytes).unwrap().to_ascii_lowercase();
            assert!(request.starts_with(&format!("connect {host}:443 http/1.1\r\n")));
            for forbidden in [
                "authorization",
                "cookie",
                "condition=",
                "markets/slug",
                "get ",
            ] {
                assert!(!request.contains(forbidden), "{request}");
            }
            match mode {
                "stall" => thread::sleep(Duration::from_millis(2200)),
                "plaintext" => {
                    socket.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
                    let mut record = [0; 5];
                    socket.read_exact(&mut record).unwrap();
                    assert_eq!(record[0], 22); // TLS handshake, not an origin HTTP request.
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"data\":[]}").unwrap();
                }
                "redirect" => socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/forbidden\r\nContent-Length: 0\r\n\r\n").unwrap(),
                _ => socket.write_all(b"HTTP/1.1 407 Authentication required\r\nContent-Length: 0\r\n\r\n").unwrap(),
            }
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        });
        let began = Instant::now();
        let response = client.read(request.clone()).unwrap();
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(response.request, request);
        assert_eq!(response.status, 0);
        assert_eq!(response.fault, Some(MarketFault::Transport));
        assert!(response.body.is_empty());
        worker.join().unwrap();
    }
}
