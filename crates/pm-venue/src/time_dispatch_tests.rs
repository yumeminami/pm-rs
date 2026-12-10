//! Guard connection, queued HTTP and ciphertext already buffered by TLS.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
use super::*;
use crate::{TimeLease, TimePoint};
use std::{io::Read, net::TcpListener, time::Instant};

#[test]
fn stale_before_connect_never_opens_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = Endpoint::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let clock = lease(endpoint.identity, 0);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("/order")
        .body(Full::new(Bytes::from_static(b"{}")))
        .unwrap();
    assert!(runtime
        .block_on(request_with_clock(
            &endpoint,
            &tls().unwrap(),
            request,
            64,
            Some(&clock)
        ))
        .is_err());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
#[test]
fn expires_after_initial_guard_connects_but_sends_zero_http_bytes() {
    connected_expiry(1);
}
#[test]
fn expires_after_enqueue_guard_still_sends_zero_bytes_at_driver_write() {
    connected_expiry(2);
}
#[test]
fn expired_lease_blocks_ciphertext_already_buffered_by_tls() {
    use crate::clock_stream::ClockStream;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{
        rustls::{self, pki_types::PrivatePkcs8KeyDer},
        TlsAcceptor,
    };

    // Existing public throwaway certificate, trusted by this test alone.
    let cert = rustls::pki_types::CertificateDer::from(
        include_bytes!("../../../fixtures/rpc-untrusted-cert.der").to_vec(),
    );
    let key = PrivatePkcs8KeyDer::from(
        include_bytes!("../../../fixtures/rpc-untrusted-key.der").to_vec(),
    );
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key.into())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let mut roots = RootCertStore::empty();
    roots.add(cert).unwrap();
    let client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(client));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            for fault in [0, 1, 2, 3, 4] {
                let root = StopRoot::new();
                let directory = pm_journal::StopDirectory::new(&root.0).unwrap();
                let stop = directory.fence().unwrap();
                let expired = fault != 0;
                let (client_io, server_io) = tokio::io::duplex(16_384);
                let mut clock = lease([7; 32], 0);
                let now = crate::wall_time_ns().unwrap();
                clock.sample = pm_clock::Sample {
                    sent_ns: now,
                    received_ns: now,
                    elapsed_ns: 0,
                    seconds: now / pm_clock::SECOND,
                };
                clock.received = Instant::now();
                if fault == 2 {
                    clock.window = Some((
                        now - 300 * pm_clock::SECOND,
                        now + 8 * pm_clock::SECOND,
                        5 * pm_clock::SECOND,
                    ));
                }
                clock.points.lock().unwrap().clear();
                let acceptor = acceptor.clone();
                let server = tokio::spawn(async move { acceptor.accept(server_io).await.unwrap() });
                let mut client = connector
                    .connect(
                        ServerName::try_from("localhost").unwrap(),
                        ClockStream::guarded(client_io, Some(&clock), Some(&stop)),
                    )
                    .await
                    .unwrap();
                let mut server = server.await.unwrap();
                let body = b"POST /order HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
                // Queue ciphertext without touching the underlying transport.
                client.get_mut().1.writer().write_all(body).unwrap();
                assert!(client.get_ref().1.wants_write());
                if expired {
                    if fault >= 3 {
                        directory
                            .publish(
                                &pm_journal::StopRecord::new(
                                    "tls-buffer",
                                    1,
                                    "stop buffered ciphertext",
                                )
                                .unwrap(),
                            )
                            .unwrap();
                        if fault == 4 {
                            directory
                                .clear_approved("tls-buffer", "review-1", 2)
                                .unwrap();
                        }
                    } else {
                        let age = if fault == 2 {
                            6 * pm_clock::SECOND
                        } else {
                            pm_clock::MAX_AGE + 1
                        };
                        let point = TimePoint {
                            wall_ns: now + age,
                            elapsed_ns: age,
                        };
                        if fault == 2 {
                            assert!(clock.sample.at(point.core()).is_ok());
                        }
                        clock.points.lock().unwrap().push_back(point);
                    }
                    assert_eq!(
                        client.flush().await.unwrap_err().kind(),
                        std::io::ErrorKind::PermissionDenied
                    );
                } else {
                    client.flush().await.unwrap();
                }
                drop(client);
                let mut bytes = Vec::new();
                let read = server.read_to_end(&mut bytes).await;
                assert!(
                    read.is_ok() || read.unwrap_err().kind() == std::io::ErrorKind::UnexpectedEof
                );
                assert_eq!(bytes, if expired { &[][..] } else { &body[..] });
            }
        })
        .await
        .unwrap();
    });
}

struct StopRoot(std::path::PathBuf);
impl StopRoot {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "pm-stop-dispatch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for StopRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[test]
fn stop_rechecks_a_pending_plain_write_and_does_not_hold_lock_across_pending() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = StopRoot::new();
    let directory = pm_journal::StopDirectory::new(&root.0).unwrap();
    let fence = directory.fence().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (socket, mut peer) = tokio::io::duplex(8);
        let mut socket = crate::DispatchStream::guarded(socket, None, Some(&fence));
        socket.write_all(b"inflight").await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(10), socket.write_all(b"later"))
                .await
                .is_err()
        );
        directory
            .publish(&pm_journal::StopRecord::new("pending", 1, "stop pending write").unwrap())
            .unwrap();
        assert_eq!(
            socket.write_all(b"later").await.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(socket.flush().await.is_err());
        assert!(socket.shutdown().await.is_err());
        drop(socket);
        let mut received = Vec::new();
        peer.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, b"inflight");
    });
}
fn connected_expiry(valid_checks: usize) {
    connected_window_expiry(valid_checks, false);
}
#[test]
fn market_cutoff_after_enqueue_blocks_bytes_while_clock_is_still_fresh() {
    connected_window_expiry(2, true);
}
fn connected_window_expiry(valid_checks: usize, market: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = Endpoint::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let worker = std::thread::spawn(move || {
        let started = Instant::now();
        let (mut socket, _) = loop {
            match listener.accept() {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(started.elapsed() < Duration::from_secs(3), "accept timeout");
                    std::thread::sleep(Duration::from_millis(1));
                }
                ready => break ready,
            }
        }
        .unwrap();
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = Vec::new();
        socket.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let mut clock = lease(endpoint.identity, valid_checks);
    if market {
        clock.window = Some((
            900 * pm_clock::SECOND,
            1008 * pm_clock::SECOND,
            5 * pm_clock::SECOND,
        ));
        let mut points = clock.points.lock().unwrap();
        points.pop_back();
        let point = TimePoint {
            wall_ns: 1002 * pm_clock::SECOND,
            elapsed_ns: 2 * pm_clock::SECOND,
        };
        assert!(clock.sample.at(point.core()).is_ok());
        points.push_back(point);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("/order")
        .body(Full::new(Bytes::from_static(b"{}")))
        .unwrap();
    assert!(runtime
        .block_on(request_with_clock(
            &endpoint,
            &tls().unwrap(),
            request,
            64,
            Some(&clock)
        ))
        .is_err());
    runtime.shutdown_background();
    assert!(worker.join().unwrap().is_empty());
}
fn lease(provider: [u8; 32], valid_checks: usize) -> TimeLease {
    let sample = pm_clock::Sample {
        sent_ns: 1000 * pm_clock::SECOND,
        received_ns: 1000 * pm_clock::SECOND,
        elapsed_ns: 0,
        seconds: 1000,
    };
    let expired = TimePoint {
        wall_ns: sample.received_ns + pm_clock::MAX_AGE + 1,
        elapsed_ns: pm_clock::MAX_AGE + 1,
    };
    let mut points = std::collections::VecDeque::new();
    for _ in 0..valid_checks {
        points.push_back(TimePoint {
            wall_ns: sample.received_ns,
            elapsed_ns: 0,
        });
    }
    points.push_back(expired);
    TimeLease {
        sample,
        received: Instant::now(),
        provider,
        window: None,
        points: std::sync::Arc::new(std::sync::Mutex::new(points)),
    }
}

#[test]
fn persistent_http_uses_one_connection_and_no_retry_after_ambiguous_close() {
    use std::io::{BufRead, BufReader, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let peer = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        for expected in ["/first", "/second", "/ambiguous"] {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("POST {expected} HTTP/1.1\r\n"));
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                assert!(!line.is_empty());
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = [0; 2];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"{}");
            if expected != "/ambiguous" {
                reader
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .unwrap();
            }
        }
        drop(reader);
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
    let persistent = Persistent::new(endpoint).unwrap();
    let request = |path| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "localhost")
            .header("connection", "close")
            .body(Full::new(Bytes::from_static(b"{}")))
            .unwrap()
    };
    for path in ["/first", "/second"] {
        assert_eq!(
            persistent
                .request(request(path), 64, None, None)
                .unwrap()
                .status,
            200
        );
    }
    assert!(persistent
        .request(request("/ambiguous"), 64, None, None)
        .is_err());
    peer.join().unwrap();
}

#[test]
fn market_revoked_after_enqueue_sends_zero_bytes_on_new_and_reused_http_connections() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    for reuse in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint =
            Endpoint::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let peer = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            if reuse {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /warm "));
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    assert!(!line.is_empty());
                    if line == "\r\n" {
                        break;
                    }
                }
                reader
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
            }
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            assert!(bytes.is_empty());
        });
        let gate = crate::PostGate::new({
            let checks = AtomicUsize::new(0);
            move || checks.fetch_add(1, Ordering::SeqCst) == 0
        });
        let mut post = Request::builder()
            .method("POST")
            .uri("/order")
            .header("host", "localhost")
            .body(Full::new(Bytes::from_static(b"{}")))
            .unwrap();
        post.extensions_mut().insert(gate.clone());
        let result = if reuse {
            let client = Persistent::new(endpoint).unwrap();
            let warm = Request::builder()
                .uri("/warm")
                .header("host", "localhost")
                .body(Full::new(Bytes::new()))
                .unwrap();
            assert_eq!(client.request(warm, 64, None, None).unwrap().status, 200);
            client.request(post, 64, None, None)
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(request(&endpoint, &tls().unwrap(), post, 64))
        };
        assert!(matches!(
            crate::ClobClient::http_outcome(Some(&gate), result),
            Err(Error::Field(crate::LOCAL_POST_WITHHELD))
        ));
        peer.join().unwrap();
    }
}

#[test]
fn classify_pre_http_disconnect_and_accepted_post_with_lost_reply() {
    // TLS peer closes during handshake, or HTTP peer reads the entire order
    // then drops the reply. Both requests end in an actual transport error.
    for persistent in [false, true] {
        for before_http in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let scheme = if before_http { "https" } else { "http" };
            let endpoint =
                Endpoint::parse(&format!("{scheme}://{}", listener.local_addr().unwrap())).unwrap();
            let peer = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                if before_http {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    assert_eq!(byte[0], 0x16); // TLS handshake
                } else {
                    use std::io::{BufRead, BufReader};
                    let mut r = BufReader::new(stream);
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    assert!(line.starts_with("POST /order "));
                    loop {
                        line.clear();
                        assert_ne!(r.read_line(&mut line).unwrap(), 0);
                        if line == "\r\n" {
                            break;
                        }
                    }
                    let mut body = [0; 2];
                    r.read_exact(&mut body).unwrap();
                    assert_eq!(&body, b"{}");
                }
            });
            let gate = crate::PostGate::new(|| true);
            let mut post = Request::builder()
                .method("POST")
                .uri("/order")
                .header("host", "localhost")
                .body(Full::new(Bytes::from_static(b"{}")))
                .unwrap();
            post.extensions_mut().insert(gate.clone());
            let result = if persistent {
                Persistent::new(endpoint)
                    .unwrap()
                    .request(post, 64, None, None)
            } else {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(request(&endpoint, &tls().unwrap(), post, 64))
            };
            peer.join().unwrap();
            assert!(result.is_err());
            let outcome = crate::ClobClient::http_outcome(Some(&gate), result);
            if before_http {
                assert!(matches!(
                    outcome,
                    Err(Error::Field(crate::LOCAL_POST_WITHHELD))
                ));
                assert!(!gate.allow_write());
            } else {
                assert!(outcome.unwrap().is_none());
                assert!(gate.first_write_ms().is_some());
            }
        }
    }
}
