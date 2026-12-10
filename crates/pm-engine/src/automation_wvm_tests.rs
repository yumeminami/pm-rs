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

fn wvm_config(maker_edge_ppt: i64) -> Config {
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
    strategy
}

fn ready_at(maker_edge_ppt: i64, suffix: &str, origin: &str) -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-wvm-owner-{}-{maker_edge_ppt}-{suffix}",
        std::process::id()
    )));
    let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
    let mut engine = money::initial(&dir.0, &providers, &["1234".into(), "5678".into()], origin);
    let strategy = wvm_config(maker_edge_ppt);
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
                window_loss_micros: Some(5_000_000),
                cumulative_loss_micros: Some(10_000_000),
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

#[cfg(unix)]
#[test]
fn twenty_ms_refresh_is_soft_for_makers_and_excludes_takers() {
    let (_dir, mut maker) = ready_at(20_000_000_000, "maker-recheck", "http://127.0.0.1:9");
    assert!(maker.account.execution.orders()[&1].input.post_only);
    assert_eq!(maker.account.wvm_maker_recheck_age(1, OPEN_MS + 20), None);
    assert_eq!(
        maker.account.wvm_maker_recheck_age(1, OPEN_MS + 21),
        Some(21)
    );
    maker.automation_event(OPEN_MS + 21, Source::Clock).unwrap();
    assert_eq!(
        maker.account.automation_action_at(OPEN_MS + 21).unwrap(),
        Some((1, false))
    );
    maker
        .automation_event(
            OPEN_MS + 22,
            Source::Book {
                market: 1,
                leg: Leg::Up,
                source_ms: OPEN_MS + 22,
                bids: vec![],
                asks: vec![],
            },
        )
        .unwrap();
    assert_ne!(
        maker.account.automation_action_at(OPEN_MS + 22).unwrap(),
        Some((1, false))
    );
    let (_dir, taker) = ready_at(
        1_000_000_000_000,
        "taker-no-maker-recheck",
        "http://127.0.0.1:9",
    );
    assert!(!taker.account.execution.orders()[&1].input.post_only);
    assert_eq!(taker.account.wvm_maker_recheck_age(1, OPEN_MS + 21), None);
}

#[test]
fn wvm_dispatch_requires_fresh_executable_depth_after_a_delay() {
    let (_dir, mut engine) = ready_at(1_000_000_000_000, "dispatch-depth", "http://127.0.0.1:9");
    let input = engine.account.execution.orders()[&1].input.clone();
    assert!(!input.post_only);
    engine.account.automation_sendable(&input, OPEN_MS).unwrap();
    assert!(matches!(
        engine.account.automation_sendable(&input, OPEN_MS + 251),
        Err(Error::Invalid("WVM dispatch stale depth"))
    ));
    let apply = |engine: &mut Engine, offset, qty| {
        engine
            .automation_event(
                OPEN_MS + offset,
                Source::Book {
                    market: 1,
                    leg: Leg::Up,
                    source_ms: OPEN_MS + offset,
                    bids: vec![(2400, 30_000_000)],
                    asks: vec![(2500, qty)],
                },
            )
            .unwrap();
    };
    apply(&mut engine, 300, 30_000_000);
    engine
        .account
        .automation_sendable(&input, OPEN_MS + 300)
        .unwrap();
    engine
        .automation_event(
            OPEN_MS + 1_500,
            Source::Book {
                market: 1,
                leg: Leg::Down,
                source_ms: OPEN_MS + 1_500,
                bids: vec![(7500, 30_000_000)],
                asks: vec![(7600, 30_000_000)],
            },
        )
        .unwrap();
    apply(&mut engine, 2_025, 30_000_000);
    engine
        .account
        .automation_sendable(&input, OPEN_MS + 2_025)
        .unwrap();
    apply(&mut engine, 2_026, 1_000_000);
    assert!(engine
        .account
        .automation_sendable(&input, OPEN_MS + 2_026)
        .is_err());
    assert!(engine.account.execution.orders()[&1].terminal());
    assert_eq!(
        engine.account.execution.orders()[&1].hold().unwrap(),
        Hold::Cash(Micros::new(0))
    );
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

#[cfg(all(unix, feature = "paper"))]
#[test]
fn shared_wvm_profile_replays_the_live_maker_intent() {
    use serde_json::json;

    let (_live, engine) = ready_at(20_000_000_000, "paper-parity", "http://127.0.0.1:9");
    let live = &engine.account.execution.orders()[&1];
    let decision = &engine.account.automation.as_ref().unwrap().decisions;
    let probability = decision.valuations[0].probability_ppt.unwrap();
    let cash = engine.account.opening.cash;
    let start_s = 1_796_284_200_u64;
    let at = start_s * 1000;
    let path = std::env::temp_dir().join(format!(
        "wvm-paper-intent-parity-{}-{}",
        std::process::id(),
        pm_venue::wall_time_ns().unwrap()
    ));
    let root = Directory(path);
    fs::create_dir(&root.0).unwrap();
    let write = |name, value: Value| {
        let file = root.0.join(name);
        fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
        file.to_string_lossy().into_owned()
    };
    let opening = write(
        "opening.json",
        json!({
            "version":1,"profile":"wvm","cash_micros":cash,
        }),
    );
    let params = write(
        "strategy.json",
        serde_json::to_value(crate::wvm_strategy::Strategy::default()).unwrap(),
    );
    let settings = write(
        "settings.json",
        json!({
            "feed_socket":"/dev/null","maker_samples":"/dev/null",
            "btc_fee_rate_ppm":50_000,"eth_fee_rate_ppm":50_000,
            "risk":{"initial_cash_micros":cash,"window_cost_micros":100_000_000,
                    "total_cost_micros":200_000_000,"window_net_micros":20_000_000,
                    "total_net_micros":40_000_000},
            "rules":{"kind":"mm","base_qty_micros":5_000_000,"delta_ppt":0,
                     "shrink_ppt":0,"fair_refresh_ms":250,"min_maker_edge_ppt":0,
                     "min_taker_edge_ppt":0},
            "settlement_guard":{"window_loss_micros":100_000_000,
                                "take_profit_micros":100_000_000},
            "evidence_execution":{"arrival_ms":250,"maker_lifetime_ms":1_000,"cancel_ms":100},
        }),
    );
    let side = |bid, ask| {
        json!({
            "bid_pips":bid,"ask_pips":ask,"bid_size_micros":30_000_000,
            "ask_size_micros":30_000_000,"bbo_at_ms":at,"depth_at_ms":at,
        })
    };
    let tape = write(
        "tape.json",
        json!({
            "version":1,"cases":[{"id":"shared-input","at_ms":at,"markets":[{
                "market":{"series":"BTC5","start_s":start_s,"slug":format!("btc-updown-5m-{start_s}"),
                    "condition_id":format!("0x{:064x}",1),"up_token":"1234","down_token":"5678"},
                "up":side(2400,2500),"down":side(7500,7600),"tick":100,"minimum":5_000_000,
                "supports_twap60":true,"model_ppt":probability,
            }]}],
        }),
    );
    let journal = root.0.join("journal").to_string_lossy().into_owned();
    let exported = root.0.join("events.jsonl");
    let run = |command: &str, args: Vec<String>| {
        let mut all = vec![command.into(), journal.clone()];
        all.extend(args);
        crate::engine::run(all).unwrap();
    };
    run("paper-calibrated-init", vec![opening, params]);
    run("paper-calibrated-mm-replay", vec![settings, tape]);
    run(
        "paper-calibrated-export",
        vec![exported.to_string_lossy().into_owned()],
    );
    let receipts = fs::read_to_string(exported).unwrap();
    let mut orders = Vec::new();
    for line in receipts.lines() {
        let record = serde_json::from_str::<Value>(line).unwrap();
        if let Some(events) = record["events"].as_array() {
            orders.extend(
                events
                    .iter()
                    .filter(|e| e["kind"] == "evidence_order")
                    .cloned(),
            );
        }
    }
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0]["order"]["role"], "maker");
    assert_eq!(orders[0]["order"]["token"], live.input.token);
    assert_eq!(orders[0]["order"]["price_pips"], live.intent.price().pips());
    assert_eq!(
        orders[0]["order"]["size_micros"],
        live.intent.signed_shares().micros()
    );
}

#[test]
fn local_withheld_is_bound_to_one_order_and_survives_restart() {
    for signed in [false, true] {
        let suffix = if signed {
            "withheld-signed"
        } else {
            "withheld-unsigned"
        };
        let (dir, mut engine) = ready_at(20_000_000_000, suffix, "http://127.0.0.1:9");
        if signed {
            history_tests::sign(&mut engine, 1);
        }
        let expiry = engine.account.wvm_send_deadline(1).unwrap();
        if !signed {
            assert!(engine.withhold_wvm(1, false, expiry).is_err());
        }
        let at_ms = expiry + 1;
        assert!(engine.withhold_wvm(1, !signed, at_ms).is_err());
        assert!(!engine.account.execution.orders()[&1].terminal());
        engine.withhold_wvm(1, signed, at_ms).unwrap();
        assert!(engine.withhold_wvm(1, signed, at_ms).is_err());
        drop(engine);
        let reopened = Engine::load_mode(&dir.0, true).unwrap();
        let order = &reopened.account.execution.orders()[&1];
        assert!(order.terminal() && !order.core().risk().needs_reconcile());
        assert_eq!(order.hold().unwrap(), Hold::Cash(Micros::new(0)));
    }
}

#[test]
fn prepared_without_a_local_terminal_record_keeps_its_hold_after_restart() {
    let (dir, mut engine) = ready_at(20_000_000_000, "withheld-crash", "http://127.0.0.1:9");
    let hash = history_tests::sign(&mut engine, 1);
    let hold = engine.account.execution.orders()[&1].hold().unwrap();
    assert!(matches!(hold, Hold::Cash(value) if value.micros() > 0));
    drop(engine);
    let engine = Engine::load_mode(&dir.0, true).unwrap();
    let order = &engine.account.execution.orders()[&1];
    assert_eq!(order.hash, hash);
    assert_eq!(order.hold().unwrap(), hold);
    assert!(!order.unsigned && !order.terminal());
}

#[cfg(unix)]
#[test]
fn preview_during_fenced_write_cannot_cancel_the_unsent_taker() {
    let (dir, mut engine) = ready_at(1_000_000_000_000, "wal-preview", "http://127.0.0.1:9");
    let before = engine.account.automation_digest().unwrap();
    let (input, hash, seq, receipt) = history_tests::buffer_signed(&mut engine, 1);
    let io = engine.writer.begin_background_commit().unwrap();
    let apply_prepared = |account: &mut Account| {
        account.prepared(input.clone(), hash).unwrap();
        account.execution.order_mut(&1).unwrap().prepared_request =
            Some(pm_venue::RequestBinding::prepared(seq, &receipt));
    };
    let mut projected = engine.account.automation_snapshot().unwrap();
    apply_prepared(&mut projected);
    let event = Event {
        sequence: projected.automation.as_ref().unwrap().sequence + 1,
        at_ms: OPEN_MS + 1,
        input: Source::Clock,
    };
    let candidates = projected.preview_wvm_quotes(&event).unwrap();
    assert!(candidates
        .steps
        .iter()
        .flat_map(|step| &step.operations)
        .any(|op| matches!(op, crate::strategy_runtime::Op::Cancel { id: 1, .. })));
    assert_eq!(engine.account.automation_digest().unwrap(), before);
    engine
        .account
        .automation_sendable(&input, OPEN_MS + 1)
        .unwrap();
    assert!(engine.writer.synced_point().is_err());
    let durable = io.persist().unwrap();
    engine.writer.finish_background_commit(durable).unwrap();
    apply_prepared(&mut engine.account);
    let expected = engine.account.automation_digest().unwrap();
    drop(engine);
    for resimulate in [false, true] {
        assert_eq!(
            Engine::load_mode(&dir.0, resimulate)
                .unwrap()
                .account
                .automation_digest()
                .unwrap(),
            expected
        );
    }
}

#[cfg(unix)]
#[test]
fn late_eight_share_fill_invalidates_unsigned_candidate_and_recovers() {
    let (dir, mut e) = ready_at(20_000_000_000, "late-eight", "http://127.0.0.1:9");
    let hash = history_tests::sign(&mut e, 1);
    e.record_reply(history_tests::cancel_reply(&e, 1)).unwrap();
    e.wvm_auditor = Some(crate::automation::wvm_plan::Auditor::start().unwrap());
    e.automation_event(OPEN_MS + 1, Source::Clock).unwrap();
    let candidate = e.account.execution.orders()[&2].input.clone();
    assert!(e.account.wvm_position_current(2).unwrap());
    assert!(e.writer.has_buffered_records());
    let receipt = money::fill_receipt(&e, 1, hash, "1234", 8_000_000, 1_920_000, 0);
    e.apply_receipt(1, receipt).unwrap();
    assert_eq!(e.account.execution.orders()[&1].executed().gross, 8_000_000);
    assert!(e.wvm_replan);
    assert!(!e.account.wvm_position_current(2).unwrap());
    assert!(e
        .account
        .automation_sendable(&candidate, OPEN_MS + 2)
        .is_err());
    e.automation_event(OPEN_MS + 2, Source::Clock).unwrap();
    let old = &e.account.execution.orders()[&2];
    assert!(old.unsigned && old.terminal());
    assert_eq!(old.hold().unwrap(), Hold::Cash(Micros::new(0)));
    assert!(e
        .account
        .automation
        .as_ref()
        .unwrap()
        .decisions
        .steps
        .iter()
        .any(|s| s.reason == "wvm_position_changed"));
    e.finish_wvm_audits().unwrap();
    let expected = e.account.automation_digest().unwrap();
    drop(e);
    for resimulate in [false, true] {
        let e = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(e.account.automation_digest().unwrap(), expected);
    }
}

#[cfg(unix)]
#[test]
fn compact_plan_crash_before_and_after_prepared_has_one_recoverable_identity() {
    for prepared in [false, true] {
        let (dir, mut e) = ready_at(
            20_000_000_000,
            &format!("v2-crash-{prepared}"),
            "http://127.0.0.1:9",
        );
        e.automation_event(OPEN_MS, Source::Pause).unwrap();
        e.automation_event(OPEN_MS, Source::Resume).unwrap();
        let hash = history_tests::sign(&mut e, 2);
        e.record_reply(history_tests::cancel_reply(&e, 2)).unwrap();
        let before = e.account.automation_digest().unwrap();
        e.wvm_auditor = Some(crate::automation::wvm_plan::Auditor::start().unwrap());
        e.automation_event(OPEN_MS + 1, Source::Clock).unwrap();
        assert!(e.writer.has_buffered_records());
        let committed = if prepared {
            let next_hash = history_tests::sign(&mut e, 3);
            assert_ne!(next_hash, hash);
            Some((next_hash, e.account.execution.orders()[&3].hold().unwrap()))
        } else {
            None
        };
        drop(e); // no graceful audit flush
        let restored = Engine::load_mode(&dir.0, false).unwrap();
        if let Some((hash, hold)) = committed {
            let order = &restored.account.execution.orders()[&3];
            assert!(!order.unsigned && order.prepared_request.is_some());
            assert_eq!((order.hash, order.hold().unwrap()), (hash, hold));
        } else {
            assert_eq!(restored.account.automation_digest().unwrap(), before);
            assert!(!restored.account.execution.orders().contains_key(&3));
        }
    }
}

#[cfg(unix)]
#[test]
fn compact_recovery_rejects_changed_decisions_and_wrong_audit() {
    use crate::automation::{
        wvm_plan::{Audit, Auditor, Recovery},
        DigestCache,
    };
    let (_dir, e) = ready_at(20_000_000_000, "v2-audit", "http://127.0.0.1:9");
    let mut account = e.account.automation_snapshot().unwrap();
    let event = Event {
        sequence: account.automation.as_ref().unwrap().sequence + 1,
        at_ms: OPEN_MS + 1,
        input: Source::Clock,
    };
    let before = account.automation_digest().unwrap();
    let mut recovery = Recovery::default();
    let mut cache = DigestCache::default();
    let (_, mut damaged, _) = account.plan_wvm(event.clone()).unwrap();
    damaged.decisions.valuations.clear();
    assert!(recovery.plan(&mut account, damaged, &mut cache).is_err());
    assert_eq!(account.automation_digest().unwrap(), before);
    let (next, record, _) = account.plan_wvm(event.clone()).unwrap();
    let mut worker = Auditor::start().unwrap();
    worker
        .submit(event.sequence, account.automation_snapshot().unwrap(), next)
        .unwrap();
    recovery.plan(&mut account, record, &mut cache).unwrap();
    let audit = worker.collect(true).unwrap().pop().unwrap();
    let mut wrong = serde_json::to_value(&audit).unwrap();
    wrong["after"] = serde_json::to_value([0u8; 32]).unwrap();
    let wrong: Audit = serde_json::from_value(wrong).unwrap();
    assert!(recovery.verify(&wrong).is_err());
}

#[test]
fn verified_match_watch_leaves_the_other_sendable_order_dispatchable() {
    let directory =
        Directory(std::env::temp_dir().join(format!("wvm-match-dispatch-{}", std::process::id())));
    let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
    let mut engine = money::initial(
        &directory.0,
        &providers,
        &["1234".into(), "5678".into()],
        "http://127.0.0.1:9",
    );
    seed(&mut engine, true);
    history_tests::sign(&mut engine, 1);
    engine
        .account
        .execution
        .order_mut(&1)
        .unwrap()
        .observe_state(pm_oms::OrderState::Live, 0, true)
        .unwrap();
    use crate::strategy_runtime::{Op, Runtime};
    engine
        .account
        .apply(
            1,
            Leg::Up,
            &Op::Cancel {
                id: 1,
                ready_ms: OPEN_MS + pm_oms::strategy::LATENCY_MS,
            },
        )
        .unwrap();
    assert_eq!(
        engine.account.automation_action_at(OPEN_MS + 500).unwrap(),
        Some((1, true))
    );
    let held = engine.account.execution.orders()[&1].hold().unwrap();
    engine.account.execution.order_mut(&1).unwrap().verify_match = true;
    assert_eq!(
        engine.account.automation_action_at(OPEN_MS + 500).unwrap(),
        Some((2, false))
    );
    assert_eq!(engine.account.execution.orders()[&1].hold().unwrap(), held);
}

#[test]
fn single_window_validation_uses_the_same_budget_checks() {
    use crate::strategy_runtime::lifecycle::WvmBtc5;
    let mut risk = WvmBtc5 {
        window_count: 1,
        total_cost_micros: 20_000_000,
        window_loss_micros: Some(5_000_000),
        cumulative_loss_micros: Some(5_000_000),
    };
    assert!(risk.check().is_ok());
    risk.window_loss_micros = Some(5_000_001);
    assert!(risk.check().is_err());
    risk.window_loss_micros = Some(5_000_000);
    for count in [0, 2, 3, 4, 11] {
        risk.window_count = count;
        assert!(risk.check().is_err());
    }
}

#[cfg(unix)]
#[test]
fn null_lookup_keeps_the_last_exact_match_until_a_definitive_live_read() {
    use crate::engine::match_verifier;
    let (_dir, mut engine) = ready_at(20_000_000_000, "archived-exact-match", "http://127.0.0.1:9");
    history_tests::sign(&mut engine, 1);
    let mut reply = history_tests::cancel_reply(&engine, 1);
    let mut body: Value = serde_json::from_slice(&reply.body).unwrap();
    body["status"] = "MATCHED".into();
    body["size_matched"] = "0.5".into();
    for (seq, value, expected) in [
        (41, body.clone(), Some(41)),
        (42, Value::Null, Some(41)),
        (
            43,
            {
                body["status"] = "LIVE".into();
                body
            },
            None,
        ),
    ] {
        reply.body = serde_json::to_vec(&value).unwrap();
        let observation = crate::wire::classify_with_policy(
            seq,
            &reply,
            &engine.account.execution.orders()[&1],
            true,
        );
        assert!(!observation.alarm);
        engine.account.observe(&observation).unwrap();
        match_verifier::remember(&mut engine.account, &reply, &observation, true).unwrap();
        let order = &engine.account.execution.orders()[&1];
        assert_eq!(order.last_match_seq, expected);
        assert_eq!(order.verify_match, expected.is_some());
    }
}

#[test]
fn paper_aligned_pilot_requires_explicit_loss_policy_and_retains_paper_caps() {
    use crate::strategy_runtime::lifecycle::WvmBtc5;
    let json: Value = serde_json::from_str(include_str!(
        "../../../examples/wvm-btc5-paper-aligned-risk.json"
    ))
    .unwrap();
    let read = |v: Value| serde_json::from_value::<WvmBtc5>(v);
    let policy = read(json.clone()).unwrap();
    policy.check().unwrap();
    assert!(policy.paper_aligned());
    let p = policy.params();
    assert_eq!(
        (p.market_cost_micros, p.total_cost_micros),
        (100_000_000, 200_000_000)
    );
    assert_eq!(
        (p.base_qty_micros, p.market_net_micros, p.total_net_micros),
        (17_000_000, 20_000_000, 40_000_000)
    );
    for key in ["window_loss_micros", "cumulative_loss_micros"] {
        let mut missing = json.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(read(missing).is_err());
        let mut partial = json.clone();
        partial[key] = 5_000_000.into();
        assert!(read(partial).unwrap().check().is_err());
    }
    let mut wrong_cap = json;
    wrong_cap["total_cost_micros"] = 20_000_000.into();
    assert!(read(wrong_cap).unwrap().check().is_err());
}

#[cfg(unix)]
#[test]
fn live_checkpoint_replays_suffix_and_falls_back_on_damage() {
    use crate::engine::live_checkpoint::{publish, restore};
    use crate::runtime_control::Action;
    let dir =
        Directory(std::env::temp_dir().join(format!("pm-wvm-checkpoint-{}", std::process::id())));
    let mut e = money::initial(
        &dir.0,
        &["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()],
        &["1234".into(), "5678".into()],
        "http://127.0.0.1:9",
    );
    e.runtime_control(Action::Start, 0, "test-start", "start paused")
        .unwrap();
    seed_config(&mut e, false, wvm_config(20_000_000_000));
    assert!(publish(&mut e).is_err());
    e.runtime_control(Action::CancelAll, 0, "test-drain", "stop quoting")
        .unwrap();
    assert!(publish(&mut e).is_err());
    e.runtime_control(
        Action::CancelAllFinished,
        0,
        "test-drained",
        "venue drained",
    )
    .unwrap();
    // A crash committed the plan, but its worker had not appended the audit.
    // Keep the expected hashes across the checkpoint, then check the real suffix.
    let state = e.account.automation.as_ref().unwrap();
    let event = Event {
        sequence: state.sequence + 1,
        at_ms: state.now + 1,
        input: Source::Clock,
    };
    let (next, record, _) = e.account.plan_wvm(event.clone()).unwrap();
    let mut worker = crate::automation::wvm_plan::Auditor::start().unwrap();
    worker
        .submit(
            event.sequence,
            e.account.automation_snapshot().unwrap(),
            next,
        )
        .unwrap();
    let audit = worker.collect(true).unwrap().pop().unwrap();
    append(&mut e.writer, 13, &record).unwrap();
    commit(&mut e.writer).unwrap();
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert!(!e.checkpoint_recovery.is_empty());
    publish(&mut e).unwrap();
    let drained = e.account.summary(false).unwrap();
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.summary(false).unwrap(), drained);
    assert!(e.account.runtime.as_ref().unwrap().paused);
    assert!(!e.checkpoint_recovery.is_empty());
    let mut wrong = serde_json::to_value(&audit).unwrap();
    wrong["after"][0] = (wrong["after"][0].as_u64().unwrap() ^ 1).into();
    assert!(e
        .checkpoint_recovery
        .clone()
        .verify(&serde_json::from_value(wrong).unwrap())
        .is_err());
    append(&mut e.writer, 13, &audit).unwrap();
    commit(&mut e.writer).unwrap();
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert!(e.checkpoint_recovery.is_empty());
    e.runtime_control(Action::Shutdown, 0, "test-stop", "window finished")
        .unwrap();
    publish(&mut e).unwrap();
    assert!(restore(&dir.0, &e.writer).unwrap().is_some());
    e.runtime_control(Action::Start, 0, "test-restart", "restart paused")
        .unwrap();
    let expected = e.account.summary(false).unwrap();
    drop(e);
    let read = |full| {
        Engine::load_mode(&dir.0, full)
            .unwrap()
            .account
            .summary(false)
            .unwrap()
    };
    assert_eq!(read(false), expected);
    assert_eq!(read(true), expected);
    let path = dir.0.join("backup/wvm-account-v1.cbor");
    let original = fs::read(&path).unwrap();
    for damage in [
        original[..7].to_vec(),
        {
            let mut bytes = original.clone();
            *bytes.last_mut().unwrap() ^= 1;
            bytes
        },
        {
            let mut bytes = original.clone();
            bytes[..8].fill(0);
            bytes
        },
    ] {
        fs::write(&path, damage).unwrap();
        let loaded = Engine::load(&dir.0).unwrap();
        assert!(restore(&dir.0, &loaded.writer).is_err());
        assert_eq!(loaded.account.summary(false).unwrap(), expected);
    }
    // A valid cache cannot hide a semantically invalid, correctly framed tail.
    fs::write(&path, original).unwrap();
    let mut e = Engine::load(&dir.0).unwrap();
    append(&mut e.writer, 13, &serde_json::json!({"unknown_record":1})).unwrap();
    commit(&mut e.writer).unwrap();
    drop(e);
    assert!(Engine::load_mode(&dir.0, false).is_err());
    assert!(Engine::load_mode(&dir.0, true).is_err());
}
