//! Real sockets exercise method selection, bounded failures and the two witnesses.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "../../pm-engine/tests/common/rpc.rs"]
mod server;
use pm_types::{InstrumentId, Side};
use pm_venue::{fetch_receipt, verify_receipt, ExpectedReceipt, CTF_EXCHANGE};
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn reader_uses_only_fixed_read_methods_and_verifies_both_providers() {
    let reading = server::reading(
        &format!("0x{}", "11".repeat(32)),
        &format!("0x{}", "22".repeat(20)),
    );
    let (a, b) = (server::Rpc::new(reading.clone()), server::Rpc::new(reading));
    let proof = fetch_receipt(&[a.endpoint.clone(), b.endpoint.clone()], [0x33; 32]).unwrap();
    let fill = verify_receipt(
        &proof,
        &ExpectedReceipt {
            order_hash: [0x11; 32],
            wallet: [0x22; 20],
            exchange: hex::decode(CTF_EXCHANGE.trim_start_matches("0x"))
                .unwrap()
                .try_into()
                .unwrap(),
            instrument: InstrumentId::from_decimal_str("1234").unwrap(),
            side: Side::Buy,
            builder: [0; 32],
            metadata: [0; 32],
        },
    )
    .unwrap();
    assert_eq!(fill.cash_fee_micros, 30_000);
    for server in [&a, &b] {
        let calls = server.calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0]["method"], "eth_chainId");
        assert_eq!(calls[1]["method"], "eth_getTransactionReceipt");
        assert_eq!(calls[2]["params"], json!(["finalized", false]));
        assert_eq!(calls[3]["params"], json!(["0x64", false]));
    }
}
#[test]
fn duplicate_origins_bad_schemes_redirects_oversize_and_timeout_cannot_supply_proof() {
    for other in [
        "http://example.com/rpc",
        "file:///tmp/receipt",
        "https://user:secret@example.com/rpc",
    ] {
        assert!(
            fetch_receipt(&[other.into(), "http://127.0.0.1:1/rpc".into()], [0x33; 32]).is_err()
        );
    }
    for fault in ["same-provider", "redirect", "oversize", "delay"] {
        let mut reading = server::reading(
            &format!("0x{}", "11".repeat(32)),
            &format!("0x{}", "22".repeat(20)),
        );
        match fault {
            "redirect" => reading["http_status"] = json!(302),
            "oversize" => reading["chain"] = json!("x".repeat(4097)),
            "delay" => reading["delay"] = json!(true),
            _ => {}
        }
        let a = server::Rpc::new(reading);
        let other = if fault == "same-provider" {
            format!("{}?different-path", a.endpoint)
        } else {
            "http://127.0.0.1:1/rpc".into()
        };
        let start = Instant::now();
        assert!(
            fetch_receipt(&[a.endpoint.clone(), other], [0x33; 32]).is_err(),
            "{fault}"
        );
        assert!(start.elapsed() < Duration::from_secs(6));
        assert_eq!(a.calls().len(), usize::from(fault != "same-provider"));
    }
}
