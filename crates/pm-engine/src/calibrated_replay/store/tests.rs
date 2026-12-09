//! Coverage for calibrated Paper journal replay and accounting.
#![allow(clippy::indexing_slicing, clippy::unwrap_used)]
use super::*;

struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        let nonce = pm_venue::wall_time_ns().unwrap();
        Self(std::env::temp_dir().join(format!("pm-rs-calibrated-{}-{nonce}", std::process::id())))
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn opening() -> Opening {
    Opening {
        version: 1,
        profile: Profile::DspHydrogen,
        cash_micros: 10_000_000,
        realized_micros: 0,
        last_order_id: 20,
        positions: Vec::new(),
        rebates: None,
        daily_realized: None,
        calibration_sequence: None,
        wvm_strategy: None,
    }
}

#[test]
fn frozen_wvm_strategy_recovers_its_hash_and_rejects_other_markets() {
    let dir = Directory::new();
    let strategy = crate::wvm_strategy::Strategy {
        base_qty_micros: 15_000_000,
        ..Default::default()
    };
    let opening = Opening {
        profile: Profile::Wvm,
        wvm_strategy: Some(strategy.clone()),
        ..opening()
    };
    let owner = Owner::init(&dir.0, opening).unwrap();
    drop(owner);
    let mut owner = Owner::load(&dir.0).unwrap();
    assert_eq!(owner.state.wvm_strategy, Some(strategy.clone()));
    assert_eq!(
        owner.state.view().unwrap()["wvm_strategy_sha256"],
        strategy.hash().unwrap()
    );
    let mut eth = window();
    eth.series = Series::Eth5;
    eth.slug = "eth-updown-5m-300".into();
    assert!(owner.state.market(eth).is_err());
    assert!(owner.state.windows.is_empty());
}

fn window() -> Market {
    Market {
        series: Series::Btc5,
        start_s: 300,
        slug: "btc-updown-5m-300".into(),
        condition_id: format!("0x{}", "ab".repeat(32)),
        up_token: "12345".into(),
        down_token: "98765".into(),
        external: None,
    }
}

fn submit() -> Request {
    serde_json::from_value(json!({"sequence":1,"events":[
        {"kind":"market","market":window(),"at_ms":300000},
        {"kind":"execution","point":{"id":21,"at_ms":300000,"input":{
            "kind":"order","token":"12345","side":"BUY","role":"maker","price_pips":4500,
            "size_micros":5000000,"end_ms":600000,"fee_rate_ppm":50000,"full_taker":false,
            "quote":{"bid_pips":4600,"ask_pips":4700,"depth_at_ms":300000},
            "maker_sample":{"recorded_size_micros":15000000,"recorded_fill_micros":3000000,"delay_ms":750,"refused":false}}}}
    ]})).unwrap()
}

fn poll(sequence: u64, at: u64, bid: u32) -> Request {
    serde_json::from_value(json!({"sequence":sequence,"events":[{"kind":"execution","point":{
        "id":21,"at_ms":at,"input":{"kind":"poll","quote":{"bid_pips":bid,"ask_pips":4700,"depth_at_ms":at},"executable_top":null}}}]})).unwrap()
}

fn settle(sequence: u64, at_ms: u64, winner: Outcome) -> Request {
    Request {
        sequence,
        events: vec![Event::Settlement {
            at_ms,
            condition_id: window().condition_id,
            payout: Payout {
                winner,
                resolved_at_ms: at_ms,
                evidence_sha256: "d2".repeat(32),
                yes_fraction_micros: None,
            },
        }],
    }
}

#[test]
fn restart_replays_eligibility_and_cash_reservation_and_settles_once() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, opening()).unwrap();
    owner.apply(submit(), None).unwrap();
    assert_eq!(owner.state.account.free_cash().unwrap(), 7_750_000);
    owner.apply(poll(2, 300_725, 4400), None).unwrap();
    assert!(owner
        .state
        .account
        .orders()
        .get(&21)
        .unwrap()
        .simulator
        .eligible());
    drop(owner);
    let mut recovered = Owner::load(&dir.0).unwrap();
    assert_eq!(recovered.state.account.free_cash().unwrap(), 7_750_000);
    assert!(recovered
        .state
        .account
        .orders()
        .get(&21)
        .unwrap()
        .simulator
        .eligible());
    assert!(recovered.apply(poll(2, 300_725, 4500), None).is_err());
    recovered.apply(poll(2, 300_725, 4400), None).unwrap();
    recovered.apply(poll(3, 300_750, 4600), None).unwrap();
    assert_eq!(recovered.state.account.free_cash().unwrap(), 9_550_000);
    assert!(recovered
        .apply(settle(4, 599_999, Outcome::Up), None)
        .is_err());
    let payout = settle(4, 601_000, Outcome::Up);
    recovered.apply(payout.clone(), None).unwrap();
    assert_eq!(recovered.state.account.free_cash().unwrap(), 10_550_000);
    assert_eq!(recovered.state.realized_micros, 550_000);
    let expected = recovered.view().unwrap();
    drop(recovered);
    let mut recovered = Owner::load(&dir.0).unwrap();
    recovered.apply(payout, None).unwrap();
    assert_eq!(recovered.view().unwrap(), expected);
    assert!(recovered
        .apply(settle(5, 601_000, Outcome::Down), None)
        .is_err());
    assert_eq!(recovered.view().unwrap(), expected);
}

#[test]
fn delivered_fill_can_fail_updated_risk_and_export_keeps_terminal_receipt() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, opening()).unwrap();
    owner.apply(submit(), None).unwrap();
    let mut delivery = poll(2, 300_750, 4400);
    if let Event::Execution { point, .. } = &mut delivery.events[0] {
        if let Input::Poll {
            delivery_rejected, ..
        } = &mut point.input
        {
            *delivery_rejected = true;
        }
    }
    owner.apply(delivery, None).unwrap();
    assert_eq!(owner.latest[0]["status"], "risk_not_admitted");
    assert_eq!(owner.state.account.free_cash().unwrap(), 10_000_000);
    drop(owner);

    let output = Directory::new();
    fs::create_dir_all(&output.0).unwrap();
    let file = output.0.join("audit.jsonl");
    export(&dir.0, &file).unwrap();
    let content = fs::read_to_string(&file).unwrap();
    let rows = content
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[2]["sequence"], 2);
    assert_eq!(rows[2]["results"][0]["status"], "risk_not_admitted");
    assert_eq!(rows[3]["state"]["cash_micros"], 10_000_000);
    assert!(export(&dir.0, &file).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), content);
}

#[test]
fn delayed_taker_survives_restart_and_checks_its_original_limit() {
    let dir = Directory::new();
    let mut open = opening();
    open.profile = Profile::Wvm;
    let mut owner = Owner::init(&dir.0, open).unwrap();
    let request = serde_json::from_value(json!({"sequence":1,"events":[
        {"kind":"market","market":window(),"at_ms":300000},
        {"kind":"execution","point":{"id":21,"at_ms":300000,"input":{
            "kind":"order","token":"12345","side":"BUY","role":"taker","price_pips":4700,
            "size_micros":5000000,"end_ms":600000,"fee_rate_ppm":50000,"full_taker":false,
            "quote":{"bid_pips":4600,"ask_pips":4700,"depth_at_ms":300000},
            "taker_delay_ms":750}}}
    ]}))
    .unwrap();
    owner.apply(request, None).unwrap();
    drop(owner);
    let mut owner = Owner::load(&dir.0).unwrap();
    assert_eq!(
        owner.state.account.orders()[&21].simulator.due_ms(),
        300_750
    );
    let delivery = |sequence, time, ask, depth_at_ms| {
        serde_json::from_value(
            json!({"sequence":sequence,"events":[{"kind":"execution","point":{
            "id":21,"at_ms":time,"input":{"kind":"poll",
            "quote":{"bid_pips":null,"ask_pips":null,"depth_at_ms":null},
            "executable_top":[ask,5000000],"executable_depth_at_ms":depth_at_ms}}}]}),
        )
        .unwrap()
    };
    for (observed, received) in [(300_750, 299_999), (300_750, 300_751), (300_751, 300_000)] {
        assert!(owner
            .apply(delivery(2, observed, 4700, received), None)
            .is_err());
    }
    owner
        .apply(delivery(2, 300_749, 4700, 300_500), None)
        .unwrap();
    assert!(!owner.state.account.orders()[&21].terminal());
    owner
        .apply(delivery(3, 300_750, 4800, 300_500), None)
        .unwrap();
    assert_eq!(owner.latest[0]["status"], "ZeroFill");
    assert_eq!(owner.state.account.free_cash().unwrap(), 10_000_000);
    drop(owner);

    let output = Directory::new();
    fs::create_dir_all(&output.0).unwrap();
    let path = output.0.join("arrival.jsonl");
    export(&dir.0, &path).unwrap();
    let record = fs::read_to_string(path).unwrap();
    let batch: Value = serde_json::from_str(record.lines().nth(3).unwrap()).unwrap();
    assert_eq!(
        batch.pointer("/events/0/point/input/executable_depth_at_ms"),
        Some(&json!(300_500))
    );
}

#[test]
fn utc_credit_survives_restart_and_retirement_preserves_cash() {
    let dir = Directory::new();
    let mut open = opening();
    open.rebates = Some(
        serde_json::from_value(json!({
            "day":0,
            "maker":{"days":{"0":{"weighted_micros":200_000_000_000i64,"earned_micros":1_005_000}},
                     "earlier_earned_micros":0,"credited_micros":0},
            "taker":{"days":{},"earlier_earned_micros":0,"credited_micros":0}
        }))
        .unwrap(),
    );
    let mut owner = Owner::init(&dir.0, open).unwrap();
    owner.apply(submit(), None).unwrap();
    owner.apply(poll(2, 300_750, 4400), None).unwrap();
    owner.apply(settle(3, 601_000, Outcome::Up), None).unwrap();
    let prior = owner.state.account.free_cash().unwrap();
    let rollover = Request {
        sequence: 4,
        events: vec![Event::Retire { at_ms: UTC_DAY_MS }],
    };
    owner.apply(rollover.clone(), None).unwrap();
    assert!(owner.state.windows.is_empty());
    assert!(owner.state.account.orders().is_empty());
    assert_eq!(
        owner.state.account.free_cash().unwrap(),
        prior.saturating_add(1_005_000)
    );
    drop(owner);
    let mut recovered = Owner::load(&dir.0).unwrap();
    recovered.apply(rollover, None).unwrap();
    assert_eq!(
        recovered.state.account.free_cash().unwrap(),
        prior.saturating_add(1_005_000)
    );
}

#[test]
fn batch_rejection_preserves_prior_commit_and_imported_cost_basis() {
    let dir = Directory::new();
    let mut config = opening();
    config.realized_micros = -557_700;
    config.positions = vec![OpeningWindow {
        market: window(),
        up: Holding {
            shares_micros: 2_754_500,
            cost_micros: 330_540,
        },
        down: Holding::default(),
        realized_micros: 0,
        took_up: false,
        took_down: false,
    }];
    let mut owner = Owner::init(&dir.0, config).unwrap();
    let first = owner.view().unwrap();
    let mut bad = submit();
    bad.events.extend(settle(1, 601_000, Outcome::Up).events);
    assert!(owner.apply(bad, None).is_err());
    assert_eq!(owner.view().unwrap(), first);
    drop(owner);
    let mut owner = Owner::load(&dir.0).unwrap();
    assert_eq!(owner.view().unwrap(), first);
    owner.apply(settle(1, 601_000, Outcome::Up), None).unwrap();
    assert_eq!(owner.state.account.free_cash().unwrap(), 12_754_500);
    assert_eq!(owner.state.realized_micros, 1_866_260);
}

fn evidence_opening(profile: Profile) -> Opening {
    Opening {
        profile,
        last_order_id: 0,
        ..opening()
    }
}

fn evidence(at_ms: u64, input: Value) -> Event {
    serde_json::from_value(json!({"kind":"market_evidence","at_ms":at_ms,"input":input})).unwrap()
}

fn evidence_order(at_ms: u64, id: u64, maker: bool, quantity: i64, full: bool) -> Event {
    serde_json::from_value(json!({
        "kind":"evidence_order","at_ms":at_ms,"order":{
            "id":id,"token":"12345","side":"BUY","role":if maker { "maker" } else { "taker" },
            "price_pips":if maker { 4500 } else { 5000 },"size_micros":quantity,"fee_rate_ppm":50000,
            "full_taker":full,"timing":{"arrival_ms":250,"maker_lifetime_ms":1000,"cancel_ms":100}
        }
    })).unwrap()
}

fn observe(owner: &mut Owner, events: Vec<Event>) -> Vec<Value> {
    owner
        .apply(
            Request {
                sequence: owner.sequence.saturating_add(1),
                events,
            },
            None,
        )
        .unwrap();
    owner.latest.clone()
}

fn print(at_ms: u64, matched_ms: u64, id: &str, size: i64) -> Event {
    evidence(
        at_ms,
        json!({"kind":"trade","token":"12345","print_id":id,"matched_ms":matched_ms,
        "aggressor":"SELL","price_pips":4500,"size_micros":size}),
    )
}

fn stress_order(at_ms: u64, id: u64, maker: bool) -> Event {
    let mut json =
        serde_json::to_value(evidence_order(at_ms, id, maker, 5_000_000, false)).unwrap();
    json["order"]["timing"]["stress"] = json!("severe");
    serde_json::from_value(json).unwrap()
}

fn stress_depth(at_ms: u64, ask_micros: i64) -> Event {
    evidence(
        at_ms,
        json!({"kind":"depth","token":"12345","bids":[[4500,10_000_000]],"asks":[[4700,ask_micros]]}),
    )
}

#[test]
fn severe_maker_needs_fresh_arrival_and_extra_queue_then_books_surcharge() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::DualMm)).unwrap();
    let results = observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: 300_000,
                market: window(),
            },
            stress_order(300_000, 21, true),
            stress_depth(301_900, 50_000_000),
            evidence(302_000, json!({"kind":"clock"})),
            print(302_100, 302_099, "displayed", 10_000_000),
            print(302_200, 302_199, "extra", 5_000_000),
            print(302_300, 302_299, "ours", 5_000_000),
        ],
    );
    assert_eq!(results[1]["due_ms"], 302_000);
    assert_eq!(results[2]["reports"], json!([]));
    assert_eq!(results[3]["reports"][0]["status"], "accepted");
    assert_eq!(results[4]["reports"], json!([]));
    assert_eq!(results[5]["reports"], json!([]));
    let fill = &results[6]["reports"][0];
    assert_eq!(fill["filled_micros"], 5_000_000);
    assert_eq!(fill["fee_micros"], 100_000);
    assert_eq!(fill["rebate_micros"], 0);
    let view = owner.state.view().unwrap();
    drop(owner);
    assert_eq!(Owner::load(&dir.0).unwrap().state.view().unwrap(), view);
}

#[test]
fn severe_cancel_keeps_order_live_until_cancel_arrival() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::DualMm)).unwrap();
    let results = observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: 300_000,
                market: window(),
            },
            stress_order(300_000, 21, true),
            stress_depth(301_900, 50_000_000),
            evidence(302_000, json!({"kind":"clock"})),
            evidence(302_050, json!({"kind":"cancel","id":21})),
            print(303_549, 303_548, "partial", 17_000_000),
            evidence(303_550, json!({"kind":"clock"})),
            print(303_600, 303_599, "after_cancel", 50_000_000),
        ],
    );
    assert_eq!(results[4]["reports"], json!([]));
    assert_eq!(results[5]["reports"][0]["filled_micros"], 2_000_000);
    assert_eq!(results[6]["reports"][0]["reason"], "canceled");
    assert_eq!(results[6]["reports"][0]["matched_micros"], 2_000_000);
    assert_eq!(results[7]["reports"], json!([]));
}

#[test]
fn severe_taker_rejects_stale_or_thin_depth_and_fills_only_when_covered() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::DualMm)).unwrap();
    let results = observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: 300_000,
                market: window(),
            },
            stress_depth(300_000, 50_000_000),
            stress_order(300_000, 21, false),
            evidence(302_000, json!({"kind":"clock"})),
            stress_order(302_100, 22, false),
            stress_depth(304_000, 39_999_999),
            evidence(304_100, json!({"kind":"clock"})),
            stress_order(304_200, 23, false),
            stress_depth(306_100, 40_000_000),
            evidence(306_200, json!({"kind":"clock"})),
        ],
    );
    assert_eq!(
        results[3]["reports"][0]["reason"],
        "arrival_depth_unavailable"
    );
    assert_eq!(
        results[6]["reports"][0]["reason"],
        "stress_insufficient_depth"
    );
    let fill = &results[9]["reports"][1];
    assert_eq!(fill["filled_micros"], 5_000_000);
    assert_eq!(fill["price_pips"], 4700);
    assert_eq!(fill["fee_micros"], 162_275);
}

#[test]
fn visible_queue_shared_prints_partial_cancel_and_restart() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::DualMm)).unwrap();
    observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: 300_000,
                market: window(),
            },
            evidence(
                300_000,
                json!({"kind":"depth","token":"12345","bids":[[4500,100_000_000]],"asks":[[4700,8_000_000]]}),
            ),
            evidence_order(300_000, 21, true, 5_000_000, false),
            evidence_order(300_000, 22, true, 5_000_000, false),
        ],
    );
    // A quote at the limit and a late report for a pre-arrival trade don't give fills
    // or reduce the visible queue present when our quotes joined.
    let late = observe(
        &mut owner,
        vec![print(300_300, 300_200, "late", 100_000_000)],
    );
    assert_eq!(late[0]["reports"].as_array().unwrap().len(), 2);
    let fills = observe(
        &mut owner,
        vec![
            print(300_400, 300_399, "a", 60_000_000),
            print(300_450, 300_449, "b", 45_000_000),
            print(300_451, 300_449, "b", 45_000_000),
        ],
    );
    assert_eq!(fills[0]["reports"], json!([]));
    assert_eq!(fills[1]["reports"][0]["id"], 21);
    assert_eq!(fills[1]["reports"][0]["filled_micros"], 5_000_000);
    assert_eq!(fills[2]["status"], "duplicate_trade");
    assert_eq!(owner.state.account.orders().get(&22).unwrap().matched(), 0);
    observe(
        &mut owner,
        vec![evidence(300_500, json!({"kind":"cancel","id":22}))],
    );
    let before = owner.state.view().unwrap();
    drop(owner);
    let mut owner = Owner::load(&dir.0).unwrap();
    assert_eq!(owner.state.view().unwrap(), before);
    let fills = observe(
        &mut owner,
        vec![
            print(300_550, 300_550, "c", 2_000_000),
            print(300_610, 300_610, "d", 2_000_000),
        ],
    );
    assert_eq!(fills[0]["reports"][0]["filled_micros"], 2_000_000);
    assert_eq!(fills[1]["reports"][0]["reason"], "canceled");
    assert_eq!(owner.state.account.free_cash().unwrap(), 6_850_000);
    assert_eq!(
        owner.state.account.orders().get(&22).unwrap().matched(),
        2_000_000
    );
    owner
        .apply(
            settle(owner.sequence.saturating_add(1), 600_000, Outcome::Up),
            None,
        )
        .unwrap();
    assert_eq!(owner.latest[0]["net_pnl_micros"], 3_850_000);
}

#[test]
fn taker_arrival_walks_price_levels_and_spends_each_share_once() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::Wvm)).unwrap();
    observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: 300_000,
                market: window(),
            },
            evidence(
                300_000,
                json!({"kind":"depth","token":"12345","bids":[[3900,10_000_000]],"asks":[[4400,8_000_000]]}),
            ),
            evidence_order(300_000, 1, false, 7_000_000, true),
            evidence_order(300_000, 2, false, 5_000_000, false),
            evidence_order(300_000, 3, false, 3_000_000, false),
        ],
    );
    let rows = observe(
        &mut owner,
        vec![
            evidence(
                300_249,
                json!({"kind":"depth","token":"12345","bids":[[3900,10_000_000]],"asks":[[4000,2_000_000],[5000,4_000_000],[5100,20_000_000]]}),
            ),
            evidence(300_250, json!({"kind":"clock"})),
        ],
    );
    let fills = rows[1]["reports"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["status"] == "fill")
        .map(|r| {
            (
                &r["id"],
                &r["price_pips"],
                &r["filled_micros"],
                &r["fee_micros"],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        fills,
        vec![
            (&json!(2), &json!(4000), &json!(2_000_000), &json!(24_000)),
            (&json!(2), &json!(5000), &json!(3_000_000), &json!(37_500)),
            (&json!(3), &json!(5000), &json!(1_000_000), &json!(12_500)),
        ]
    );
    assert_eq!(owner.state.account.free_cash().unwrap(), 7_126_000);
    observe(
        &mut owner,
        vec![
            evidence(
                300_300,
                json!({"kind":"depth","token":"12345","bids":[[3900,10_000_000]],"asks":[[4000,2_000_000],[5000,4_000_000],[5100,20_000_000]]}),
            ),
            evidence_order(300_300, 4, false, 5_000_000, false),
            evidence(300_550, json!({"kind":"clock"})),
        ],
    );
    assert_eq!(owner.state.account.free_cash().unwrap(), 7_126_000);
}

#[test]
fn depth_only_and_feed_gap_cannot_book_maker_fills() {
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::DualMm)).unwrap();
    let rows = observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: 300_000,
                market: window(),
            },
            evidence_order(300_000, 1, true, 5_000_000, false),
            evidence(
                300_251,
                json!({"kind":"depth","token":"12345","bids":[[4500,10_000_000]],"asks":[[4700,8_000_000]]}),
            ),
            evidence_order(300_252, 2, true, 5_000_000, false),
            evidence(
                300_600,
                json!({"kind":"depth","token":"12345","bids":[[4500,1_000_000]],"asks":[[4700,8_000_000]]}),
            ),
            evidence(300_601, json!({"kind":"gap","token":"12345"})),
            print(300_602, 300_600, "after-gap", 50_000_000),
        ],
    );
    assert_eq!(rows[2]["reports"][0]["reason"], "arrival_depth_unavailable");
    assert_eq!(rows[4]["reports"][0]["status"], "accepted");
    assert_eq!(rows[5]["reports"][0]["reason"], "market_data_gap");
    assert_eq!(rows[6]["reports"], json!([]));
    assert_eq!(owner.state.account.free_cash().unwrap(), 10_000_000);
}

#[test]
fn external_no_uses_the_yes_sell_queue_and_venue_settlement_fee() {
    use pm_feeds::outcome_venues::{Market as PublicMarket, Venue};
    let dir = Directory::new();
    let mut owner = Owner::init(&dir.0, evidence_opening(Profile::DualMm)).unwrap();
    let market = external_market::ExternalMarket::bind(
        &PublicMarket {
            venue: Venue::Hyperliquid,
            id: "#582890".into(),
            label: "BTC5",
            market_type: "close_threshold",
            settlement_reference: "verified fixture",
            starts_at_ms: None,
            expires_at_ms: 600_000,
            threshold: Some("60000".into()),
            collateral: "USDC".into(),
        },
        700,
    )
    .unwrap();
    let at = 300_000;
    let order = serde_json::from_value(json!({"kind":"evidence_order","at_ms":at,
      "order":{"id":21,"token":market.down_token,"side":"BUY","role":"maker","price_pips":4500,
      "size_micros":5_000_000,"fee_rate_ppm":0,
      "timing":{"arrival_ms":250,"maker_lifetime_ms":1000,"cancel_ms":100}}}))
    .unwrap();
    observe(
        &mut owner,
        vec![
            Event::Market {
                at_ms: at,
                market: market.clone(),
            },
            evidence(
                at,
                json!({"kind":"depth","token":market.up_token,"bids":[[4400,4_000_000]],"asks":[[5500,5_000_000]]}),
            ),
            order,
        ],
    );
    let rows = observe(
        &mut owner,
        vec![
            evidence(
                300_400,
                json!({"kind":"trade","token":market.up_token,"print_id":"one",
            "matched_ms":300_399,"aggressor":"BUY","price_pips":5500,"size_micros":8_000_000}),
            ),
            evidence(
                300_401,
                json!({"kind":"trade","token":market.up_token,"print_id":"one",
            "matched_ms":300_399,"aggressor":"BUY","price_pips":5500,"size_micros":8_000_000}),
            ),
            evidence(600_000, json!({"kind":"clock"})),
            Event::Settlement {
                at_ms: 600_000,
                condition_id: market.condition_id.clone(),
                payout: Payout {
                    winner: Outcome::Down,
                    resolved_at_ms: 600_000,
                    evidence_sha256: "9f".repeat(32),
                    yes_fraction_micros: Some(0),
                },
            },
        ],
    );
    assert_eq!(rows[0]["reports"][1]["filled_micros"], 3_000_000);
    assert_eq!(rows[0]["reports"][1]["price_pips"], 4500);
    assert_eq!(rows[1]["status"], "duplicate_trade");
    assert_eq!(rows[3]["payout_micros"], 2_997_900);
    assert_eq!(rows[3]["net_pnl_micros"], 1_647_900);
    let before = owner.state.view().unwrap();
    drop(owner);
    assert_eq!(Owner::load(&dir.0).unwrap().state.view().unwrap(), before);
}
