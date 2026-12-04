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
    }
}

fn window() -> Market {
    Market {
        series: Series::Btc5,
        start_s: 300,
        slug: "btc-updown-5m-300".into(),
        condition_id: format!("0x{}", "ab".repeat(32)),
        up_token: "12345".into(),
        down_token: "98765".into(),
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
