//! Authenticate one two-leg POST and keep unidentified outcomes unknown.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
use super::*;
use crate::{TimeLease, WalletSigner};
use pm_journal::{LiveBound, PrivatePrepared, StopDirectory, Writer};
use pm_sign::{Domain, EoaSigner, Order};
use pm_types::{
    InstrumentId, Intent, IntentId, MarketMeta, OrderType, Price, Qty, Side, UnixSeconds,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn signed_leg(
    id: u64,
    market_start: u64,
    now: u64,
    signer: &EoaSigner,
    client: &ClobClient,
) -> (
    crate::MarketOrder,
    ExpectedSignedOrder,
    PrivatePrepared,
    pm_risk::Reservation,
) {
    let asset = InstrumentId::new([u8::try_from(id).unwrap(); 32]).unwrap();
    let size = Qty::new(5_000_000).unwrap();
    let intent = Intent::new(
        IntentId::new(id).unwrap(),
        asset,
        Side::Buy,
        Price::new(4500),
        size,
        OrderType::Gtc,
        UnixSeconds::new(0),
    )
    .unwrap();
    let authorizer = signer.address().unwrap();
    let addr = format!("0x{}", hex::encode(authorizer));
    let domain = Domain {
        version: 2,
        chain_id: 137,
        exchange: crate::receipts::bytes(crate::CTF_EXCHANGE).unwrap(),
    };
    let word = |v: u64| pm_sign::word(&v.to_be_bytes()).unwrap();
    let order = Order {
        salt: word(id),
        maker: authorizer,
        signer: authorizer,
        token_id: asset.bytes(),
        maker_amount: word(2_250_000),
        taker_amount: word(5_000_000),
        side: 0,
        signature_type: 0,
        timestamp: word(now / 1_000_000),
        metadata: [0; 32],
        builder: [0; 32],
    };
    let sig = WalletSigner::Owner.sign(&domain, &order, signer).unwrap();
    let hash = pm_sign::order_digest(&domain, &order).unwrap();
    let mut token = [0; 78];
    let body = json!({"order":{"salt":id,"maker":addr,"signer":addr,"tokenId":asset.write_decimal(&mut token).unwrap(),
        "makerAmount":"2250000","takerAmount":"5000000","expiration":"0","side":"BUY","signatureType":0,
        "timestamp":(now / 1_000_000).to_string(),"metadata":format!("0x{}", "00".repeat(32)),"builder":format!("0x{}", "00".repeat(32)),
        "signature":format!("0x{}",hex::encode(&sig))},"owner":client.credentials().owner(),"orderType":"GTC","postOnly":true,"deferExec":false});
    let pm_risk::RiskDecision::Reserved(reservation) = pm_risk::reserve(&intent) else {
        panic!("fixture must reserve")
    };
    let prepared = PrivatePrepared::from_submission(
        pm_oms::Submission::new(intent, true).unwrap(),
        &reservation,
        serde_json::to_vec(&body).unwrap(),
        hash,
        pm_codec::sha256(&sig),
    )
    .unwrap();
    let market = crate::MarketOrder {
        intent,
        metadata: MarketMeta {
            instrument: asset,
            tick: Price::new(100),
            minimum: size,
            start_ns: market_start,
            end_ns: market_start + 300_000_000_000,
            closed_at_ns: None,
            active: true,
            accepting: true,
            order_book: true,
            closed: false,
        },
    };
    (
        market,
        ExpectedSignedOrder {
            post_only: true,
            buy_budget: None,
            order,
            domain,
            authorizer,
            wallet_signer: WalletSigner::Owner,
        },
        prepared,
        reservation,
    )
}

#[test]
fn one_batch_socket_with_mixed_results_or_lost_response() {
    for lost in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let signer = EoaSigner::new(&[1; 32]).unwrap();
        let mut credentials: Value =
            serde_json::from_str(include_str!("../../../fixtures/discovery_auth.json")).unwrap();
        credentials["credentials"]["address"] =
            json!(format!("0x{}", hex::encode(signer.address().unwrap())));
        let auth =
            ApiCredentials::from_json(&serde_json::to_vec(&credentials["credentials"]).unwrap())
                .unwrap();
        let client =
            ClobClient::new(&format!("http://{}", listener.local_addr().unwrap()), auth).unwrap();
        let dir = std::env::temp_dir().join(format!("pm-venue-pair-{}-{lost}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut writer, _) = Writer::open_live(&dir, 1, LiveBound::Fresh).unwrap();
        let stop = StopDirectory::for_journal(&dir).unwrap().fence().unwrap();
        let now = crate::wall_time_ns().unwrap();
        let start = now - 20_000_000_000;
        let (a, expected_a, prepared_a, risk_a) = signed_leg(1, start, now, &signer, &client);
        let (b, expected_b, prepared_b, risk_b) = signed_leg(2, start, now, &signer, &client);
        let receipt_a = prepared_a.receipt().clone();
        let receipt_b = prepared_b.receipt().clone();
        let mut outbox = writer.outbox::<PlaceOrder>();
        let p = writer
            .append_private_prepared(0, 0, prepared_a, &risk_a)
            .unwrap();
        let seq_a = p.seq();
        outbox.queue(p).unwrap();
        let p = writer
            .append_private_prepared(0, 0, prepared_b, &risk_b)
            .unwrap();
        let seq_b = p.seq();
        outbox.queue(p).unwrap();
        let proof = writer.commit().unwrap().unwrap();
        let [permit_a, permit_b] = outbox.release(&proof).unwrap().try_into().ok().unwrap();
        let clock = TimeLease {
            sample: pm_clock::Sample {
                sent_ns: now,
                received_ns: now,
                elapsed_ns: 0,
                seconds: now / pm_clock::SECOND,
            },
            received: Instant::now(),
            provider: client.binding().provider().unwrap(),
            window: None,
            points: Arc::new(Mutex::new(Default::default())),
        };
        let accepted = format!("0x{}", hex::encode(receipt_b.order_hash()));
        let response_delay = Duration::from_millis(5);
        let peer = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /orders HTTP/1.1"));
            let mut len = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let orders: Vec<Value> = serde_json::from_slice(&body).unwrap();
            assert_eq!(orders.len(), 2);
            assert_eq!(orders[0]["order"]["salt"], 1);
            assert_eq!(orders[1]["order"]["salt"], 2);
            std::thread::sleep(response_delay);
            if !lost {
                let body = json!([{"success":true,"orderID":accepted,"status":"live"},{"success":false,"orderID":"","status":"delayed"}]).to_string();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let ([a_out, b_out], http_elapsed) = client
            .post_pair_measured(
                [
                    BatchLeg {
                        permit: permit_a,
                        sequence: seq_a,
                        receipt: &receipt_a,
                        expected: &expected_a,
                        market: a,
                    },
                    BatchLeg {
                        permit: permit_b,
                        sequence: seq_b,
                        receipt: &receipt_b,
                        expected: &expected_b,
                        market: b,
                    },
                ],
                &clock,
                &stop,
            )
            .unwrap();
        peer.join().unwrap();
        assert!(http_elapsed >= response_delay);
        assert!(a_out.body.is_empty());
        assert_eq!(b_out.body.is_empty(), lost);
        assert_eq!(a_out.evidence.order_hash, *receipt_a.order_hash());
        assert_eq!(b_out.evidence.order_hash, *receipt_b.order_hash());
        assert_eq!(
            a_out.evidence.request,
            RequestBinding::prepared(seq_a, &receipt_a)
        );
        assert_eq!(
            b_out.evidence.request,
            RequestBinding::prepared(seq_b, &receipt_b)
        );
        assert_eq!(a_out.status, if lost { 0 } else { 200 });
        drop(writer);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
