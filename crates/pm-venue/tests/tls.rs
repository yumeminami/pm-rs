//! Public throwaway self-signed fixture material must never satisfy the client.
#![allow(clippy::unwrap_used)]
use std::{
    net::TcpListener,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tokio_rustls::{
    rustls::{
        self,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
    TlsAcceptor,
};

#[test]
fn https_reader_rejects_an_untrusted_certificate() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let cert = CertificateDer::from(
            include_bytes!("../../../fixtures/rpc-untrusted-cert.der").to_vec(),
        );
        let key = PrivatePkcs8KeyDer::from(
            include_bytes!("../../../fixtures/rpc-untrusted-key.der").to_vec(),
        );
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let (stream, _) = listener.accept().await.unwrap();
                assert!(TlsAcceptor::from(Arc::new(config))
                    .accept(stream)
                    .await
                    .is_err());
            })
            .await
            .unwrap();
        });
    });
    let start = Instant::now();
    let result = pm_venue::fetch_receipt(
        &[
            format!("https://{addr}/rpc"),
            "https://localhost:1/rpc".into(),
        ],
        [0x33; 32],
    );
    assert!(matches!(
        result,
        Err(pm_venue::Error::Transport("TLS handshake"))
    ));
    assert!(start.elapsed() < Duration::from_secs(5));
    server.join().unwrap();
}
