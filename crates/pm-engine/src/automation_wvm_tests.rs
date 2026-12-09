//! WVM decisions, signed shape, and routing through the real owner with fixture data.
use super::*;
use crate::engine::tests::{redemptions as money, Directory};
use crate::strategy_runtime::Kind;
use pm_risk::Hold;
use pm_types::Micros;
use serde_json::Value;

const OPEN_MS: u64 = 1_000_000;

fn ready(maker_edge_ppt: i64) -> (Directory, Engine) {
    ready_at(maker_edge_ppt, "default", "http://127.0.0.1:9")
}

fn ready_at(maker_edge_ppt: i64, suffix: &str, origin: &str) -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-wvm-owner-{}-{maker_edge_ppt}-{suffix}",
        std::process::id()
    )));
    let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
    let mut engine = money::initial(&dir.0, &providers, &["1234".into(), "5678".into()], origin);
    let mut strategy = config();
    strategy.policy = "wvm-btc5-v1".into();
    strategy.params.base_qty_micros = 17_000_000;
    strategy.params.market_cost_micros = 100_000_000;
    strategy.params.total_cost_micros = 200_000_000;
    strategy.params.market_net_micros = 20_000_000;
    strategy.params.total_net_micros = 40_000_000;
    strategy.params.maker_edge_ppt = maker_edge_ppt;
    strategy.params.taker_edge_ppt = 15_000_000_000;
    strategy.params.shrink_ppt = 250_000_000_000;
    strategy.params.delta_ppt = 5_000_000_000;
    strategy.params.fee_rate_ppt = 50_000_000_000;
    strategy.markets[0].min_qty_micros = 5_000_000;
    assert!(strategy.check().is_err()); // The independent paired replay owner has a different policy.
    seed_config(&mut engine, false, strategy);
    for (leg, bid, ask) in [(Leg::Up, 2400, 2500), (Leg::Down, 7500, 7600)] {
        engine
            .automation_event(
                OPEN_MS,
                Source::Book {
                    market: 1,
                    leg,
                    source_ms: OPEN_MS,
                    bids: vec![(bid, 30_000_000)],
                    asks: vec![(ask, 30_000_000)],
                },
            )
            .unwrap();
    }
    engine.automation_event(OPEN_MS, Source::Resume).unwrap();
    (dir, engine)
}

#[test]
fn wvm_releases_only_an_exact_authenticated_post_rejection() {
    use crate::strategy_runtime::{
        config::Symbol,
        lifecycle::{Policy, WvmBtc5, WVM_POST_REJECTION_VERSION, WVM_SAFE_SALT_VERSION},
    };
    use pm_oms::OrderState;

    let (_dir, mut engine) = ready_at(20_000_000_000, "post-rejection", "http://127.0.0.1:9");
    let order_hash = history_tests::sign(&mut engine, 1);
    let binding = engine.account.opening.clob.as_ref().unwrap();
    let mut reply = Reply {
        id: 1,
        method: "POST".into(),
        status: 400,
        body: Vec::new(),
        error: Some("authenticated response unavailable".into()),
        auth: Some(pm_venue::ExchangeEvidence {
            operation: pm_venue::Operation::Post,
            order_hash,
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            timestamp: 1000,
            request: engine.account.execution.orders()[&1]
                .prepared_request
                .clone()
                .unwrap(),
            response_sha256: [0; 32],
            response_len: 0,
            class: "object".into(),
        }),
    };
    let set_response = |reply: &mut Reply, body: &[u8]| {
        let auth = reply.auth.as_mut().unwrap();
        auth.response_sha256 = pm_codec::sha256(body);
        auth.response_len = body.len();
    };
    set_response(&mut reply, br#"{"error":"Invalid order payload"}"#);
    transport::validate_reply(&engine.account, &reply).unwrap();
    let classify = |account: &Account, reply: &Reply| {
        classify_order_reply(account, 5, reply, &account.execution.orders()[&1])
    };
    assert_eq!(classify(&engine.account, &reply).state, "Unknown");

    engine.account.automation.as_mut().unwrap().cycle = Some(crate::automation::cycle::Cycle {
        policy: Policy {
            version: WVM_SAFE_SALT_VERSION,
            symbols: vec![Symbol::Btc],
            gamma_origin: "http://127.0.0.1:7".into(),
            data_origin: "http://127.0.0.1:8".into(),
            book_provider: [8; 32],
            quote_delay_s: 0,
            quote_cutoff_s: 30,
            settlement_delay_ms: 1000,
            btc5_trial_start_s: Some(900),
            dual_mm_btc5: None,
            wvm_btc5: Some(WvmBtc5 {
                window_count: 8,
                total_cost_micros: 20_000_000,
                window_loss_micros: 5_000_000,
                cumulative_loss_micros: 10_000_000,
            }),
        },
        markets: Default::default(),
        halted: false,
        last_fault: None,
    });
    assert_eq!(classify(&engine.account, &reply).state, "Unknown");
    let policy = &mut engine
        .account
        .automation
        .as_mut()
        .unwrap()
        .cycle
        .as_mut()
        .unwrap()
        .policy;
    policy.version = WVM_POST_REJECTION_VERSION;
    assert!((1 << 52..1 << 53).contains(&policy.order_salt(u64::MAX)));
    assert_eq!(policy.presign_timestamp(1_000_999), None);
    assert_eq!(classify(&engine.account, &reply).state, "Rejected");
    let policy = &mut engine
        .account
        .automation
        .as_mut()
        .unwrap()
        .cycle
        .as_mut()
        .unwrap()
        .policy;
    policy.version = crate::strategy_runtime::lifecycle::WVM_PRESIGN_VERSION;
    policy.check().unwrap();
    assert_eq!(policy.presign_timestamp(1_000_999), Some(1_000_000));
    assert_eq!(policy.presign_timestamp(1_001_000), Some(1_001_000));
    let rejected = classify(&engine.account, &reply);
    assert_eq!(rejected.state, "Rejected");
    assert!(rejected.definitive);
    set_response(&mut reply, br#"{"error":"order is duplicated"}"#);
    assert_eq!(classify(&engine.account, &reply).state, "Unknown");
    set_response(
        &mut reply,
        br#"{"error":"invalid post-only order: order crosses book"}"#,
    );
    assert_eq!(classify(&engine.account, &reply).state, "Rejected");
    engine.account.observe(&rejected).unwrap();
    let order = &engine.account.execution.orders()[&1];
    assert_eq!(order.state(), OrderState::Rejected);
    assert_eq!(order.hold().unwrap(), Hold::Cash(Micros::new(0)));
}

#[test]
fn wvm_recovers_a_lost_cancel_over_clob_without_resubmitting_the_buy() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::Duration,
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (dir, mut engine) = ready_at(1_000_000_000_000, "lost-cancel", &origin);
    let order_hash = history_tests::sign(&mut engine, 1);
    let hash = format!("0x{}", hex::encode(order_hash));
    let mut reported: Value =
        serde_json::from_slice(&history_tests::cancel_reply(&engine, 1).body).unwrap();
    reported["owner"] = "test-owner".into();
    reported["status"] = "LIVE".into();
    reported["size_matched"] = "6".into();
    let live = reported.to_string();
    reported["size_matched"] = "8".into();
    let still_open = reported.to_string();
    reported["status"] = "CANCELED".into();
    let canceled = reported.to_string();
    let cancel_body = serde_json::json!({"canceled":[hash],"not_canceled":{}}).to_string();
    let lookup_path = format!("GET /data/order/{hash} HTTP/1.1");
    let peer = std::thread::spawn(move || {
        for (request, reply) in [
            (lookup_path.as_str(), Some((200, live.as_str()))),
            ("DELETE /order HTTP/1.1", None),
            (lookup_path.as_str(), Some((404, "{}"))),
            (lookup_path.as_str(), Some((200, still_open.as_str()))),
            ("DELETE /order HTTP/1.1", Some((200, cancel_body.as_str()))),
            (lookup_path.as_str(), Some((200, canceled.as_str()))),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim_end(), request);
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            if let Some((status, body)) = reply {
                write!(
                    stream, "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                ).unwrap();
            }
        }
    });
    let address = format!("0x{}", hex::encode(engine.account.identity.signer));
    let credentials = pm_venue::ApiCredentials::from_json(
        &serde_json::to_vec(&serde_json::json!({
            "api_key": "test-owner",
            "api_secret": "c21va2UtdGVzdC1zZWNyZXQ=",
            "passphrase": "smoke-test",
            "address": address,
        }))
        .unwrap(),
    )
    .unwrap();
    let client = pm_venue::ClobClient::new(&origin, credentials).unwrap();
    let route = Transport::Authenticated(&client);
    engine.lookup(route, 1).unwrap();
    engine.automation_event(OPEN_MS + 1, Source::Clock).unwrap();
    assert_eq!(engine.account.automation_action().unwrap(), Some((1, true)));
    engine.cancel(route, 1).unwrap();
    let order = &engine.account.execution.orders()[&1];
    let hold = order.hold().unwrap();
    assert_eq!(order.matched(), 6_000_000);
    assert!(order.cancel_request.is_some());
    assert_eq!(engine.account.automation_action().unwrap(), None);

    drop(engine);
    let mut engine = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(engine.account.automation_action().unwrap(), None);
    engine.lookup(route, 1).unwrap();
    let order = &engine.account.execution.orders()[&1];
    assert_eq!(order.matched(), 8_000_000);
    assert_eq!(order.hold().unwrap(), hold);
    assert_eq!(engine.account.automation_action().unwrap(), Some((1, true)));
    engine.cancel(route, 1).unwrap();
    let order = &engine.account.execution.orders()[&1];
    assert!(order.terminal());
    assert_eq!(order.matched(), 8_000_000);
    assert_ne!(order.hold().unwrap(), Hold::Cash(Micros::new(0)));
    assert!(engine.account.financial_pending());
    assert_eq!(engine.account.automation_action().unwrap(), None);
    let digest = engine.account.automation_digest().unwrap();
    drop(engine);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .automation_digest()
            .unwrap(),
        digest
    );
    peer.join().unwrap();
}

#[test]
fn open_wvm_maker_reserves_exactly_its_fixed_share_amount_and_replays() {
    let (dir, engine) = ready(20_000_000_000);
    let order = &engine.account.execution.orders()[&1];
    assert_eq!(engine.account.execution.orders().len(), 1);
    assert_eq!(order.input.order_type, "GTC");
    assert!(order.input.post_only);
    assert_eq!(order.intent.signed_shares().micros(), 17_000_000);
    assert_eq!(order.hold().unwrap(), Hold::Cash(Micros::new(4_080_000)));
    assert!(engine
        .account
        .automation_sendable(&order.input, OPEN_MS)
        .is_ok());
    assert!(!engine.account.is_btc5_pair_leg(1));
    let digest = engine.account.automation_digest().unwrap();
    drop(engine);
    let replay = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(replay.account.automation_digest().unwrap(), digest);
}

#[test]
fn wvm_taker_waits_for_cancel_evidence_and_retains_the_unimported_match() {
    // Raise the fixture's Maker threshold to reach the Taker with a flat position.
    let (dir, mut engine) = ready(1_000_000_000_000);
    let order = &engine.account.execution.orders()[&1];
    assert_eq!(order.input.order_type, "GTC");
    assert!(!order.input.post_only);
    assert!(order.input.buy_budget.is_none());
    assert_eq!(order.intent.signed_shares().micros(), 17_000_000);
    assert_eq!(order.intent.price().pips(), 2500);
    assert_eq!(
        engine.account.automation.as_ref().unwrap().decisions.steps[0].operations[0],
        crate::strategy_runtime::Op::Place {
            spec: crate::strategy_runtime::Spec {
                id: 1,
                market: 1,
                leg: Leg::Up,
                kind: Kind::ShareTake,
                price_pips: 2500,
                qty_micros: 17_000_000,
                ready_ms: OPEN_MS,
                expires_ms: 1_300_000,
            }
        },
    );
    let reserved = order.hold().unwrap();
    assert_eq!(reserved, Hold::Cash(Micros::new(4_409_392)));
    let hash = history_tests::sign(&mut engine, 1);
    let reply = |engine: &Engine, status: &str, matched: &str| {
        let mut reply = history_tests::cancel_reply(engine, 1);
        let mut body: Value = serde_json::from_slice(&reply.body).unwrap();
        body["status"] = status.into();
        body["size_matched"] = matched.into();
        reply.body = serde_json::to_vec(&body).unwrap();
        let auth = reply.auth.as_mut().unwrap();
        auth.response_sha256 = pm_codec::sha256(&reply.body);
        auth.response_len = reply.body.len();
        reply
    };
    engine.record_reply(reply(&engine, "MATCHED", "6")).unwrap();
    assert!(!engine.account.alarm);
    engine.automation_event(OPEN_MS + 1, Source::Clock).unwrap();
    assert_eq!(engine.account.automation_action().unwrap(), Some((1, true)));
    assert_eq!(
        engine.account.execution.orders()[&1].hold().unwrap(),
        reserved
    );
    assert_eq!(engine.account.execution.orders()[&1].executed().gross, 0);
    // Two more shares matched before the cancellation became definitive.
    engine
        .record_reply(reply(&engine, "CANCELED", "8"))
        .unwrap();
    engine.automation_event(OPEN_MS + 2, Source::Clock).unwrap();
    let order = &engine.account.execution.orders()[&1];
    assert!(order.terminal());
    assert_eq!(order.matched(), 8_000_000);
    assert_ne!(order.hold().unwrap(), Hold::Cash(Micros::new(0)));
    assert!(engine.account.financial_pending());
    assert_eq!(engine.account.automation_action().unwrap(), None);
    let digest = engine.account.automation_digest().unwrap();
    drop(engine);
    let mut replay = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(replay.account.automation_digest().unwrap(), digest);
    assert!(replay.account.financial_pending());

    // Resolve the held match at an improved price, using a receipt and its actual fee.
    let receipt = money::fill_receipt(&replay, 1, hash, "1234", 8_000_000, 1_920_000, 72_960);
    replay.apply_receipt(1, receipt.clone()).unwrap();
    replay.apply_receipt(1, receipt).unwrap();
    let order = &replay.account.execution.orders()[&1];
    assert_eq!(order.executed().gross, 8_000_000);
    assert_eq!(order.hold().unwrap(), Hold::Cash(Micros::new(0)));
    assert_eq!(
        replay.account.execution.book().cash().unwrap().micros(),
        8_007_040
    );
    assert!(!replay.account.financial_pending());
    replay.automation_event(OPEN_MS + 3, Source::Clock).unwrap();
    assert_eq!(replay.account.execution.orders().len(), 1);
    let digest = replay.account.automation_digest().unwrap();
    drop(replay);
    let replay = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(replay.account.automation_digest().unwrap(), digest);
}
