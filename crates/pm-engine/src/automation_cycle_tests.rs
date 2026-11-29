//! Discovery and live market contracts: independent public bodies and replay.
use super::*;
use crate::{automation::cycle::Input as CycleInput, strategy_runtime::lifecycle::Policy};
use pm_feeds::{LifecycleReply, LifecycleRequest};

fn policy() -> Policy {
    Policy {
        version: 2,
        symbols: vec![Symbol::Btc],
        gamma_origin: "http://127.0.0.1:7".into(),
        data_origin: "http://127.0.0.1:8".into(),
        book_provider: [8; 32],
        quote_delay_s: 0,
        quote_cutoff_s: 20,
        settlement_delay_ms: 1000,
    }
}
fn body(next: bool) -> serde_json::Value {
    serde_json::json!({"id":if next {"2"} else {"1"}, "slug":if next {"btc-updown-5m-1200"} else {"btc-updown-5m-900"},
        "conditionId":format!("0x{}",hex::encode([if next {4} else {3};32])), "version":"v1", "outcomes":["Up","Down"],
        "outcomePrices":["0.5","0.5"], "clobTokenIds":if next {vec!["9100","9101"]} else {vec!["1234","5678"]},
        "negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1", "endDate":if next {"1970-01-01T00:25:00Z"} else {"1970-01-01T00:20:00Z"},
        "active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false})
}
fn observe(e: &mut Engine, value: serde_json::Value, at: u64, age_ms: u64) {
    e.automation_event(
        at,
        Source::Cycle {
            source: Box::new(CycleInput::Reply {
                reply: LifecycleReply {
                    request: LifecycleRequest::Discover {
                        slug: value["slug"].as_str().unwrap().into(),
                    },
                    status: 200,
                    body: value.to_string(),
                    fault: None,
                },
                received_ms: at,
                age_ms,
            }),
        },
    )
    .unwrap();
}
fn bound() -> (super::super::super::tests::Directory, Engine) {
    let (dir, mut e) = super::super::super::tests::portfolio::ready();
    let mut c = config();
    c.markets[0].start_s = 900;
    c.markets[0].quote_start_s = 900;
    c.markets[0].quote_end_s = 1180;
    seed_config(&mut e, false, c);
    e.automation_event(
        1_000_000,
        Source::Cycle {
            source: Box::new(CycleInput::Start { policy: policy() }),
        },
    )
    .unwrap();
    let clock: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    for row in clock["records"].as_array().unwrap().iter().take(3) {
        e.record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
            .unwrap();
    }
    observe(&mut e, body(false), 1_000_030, 0);
    e.automation_event(
        1_000_030,
        Source::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(900_000, 100_000_000_000)],
        },
    )
    .unwrap();
    (dir, e)
}
#[test]
fn admission_preserves_cash_reservations_and_replays_both_instruments_atomically() {
    let (dir, mut e) = bound();
    e.automation_event(1_000_030, Source::Resume).unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    let available = e.account.available().unwrap();
    assert_eq!(available.0, 9_183_616);
    assert!(e
        .account
        .execution
        .orders()
        .values()
        .all(|o| o.input.expiration == 1260));
    let input = e.account.execution.orders()[&1].input.clone();
    e.account.automation_sendable(&input, 1_000_300).unwrap();
    let mut wrong = input.clone();
    wrong.expiration = 1180;
    assert!(e.account.automation_sendable(&wrong, 1_000_030).is_err());
    observe(&mut e, body(true), 1_000_040, 0);
    assert_eq!(e.account.available().unwrap(), available);
    assert_eq!(e.account.execution.orders().len(), 2);
    assert_eq!(e.account.instrument_ids().count(), 4);
    assert_eq!(e.account.opening.portfolio.as_ref().unwrap().len(), 2);
    for token in ["9100", "9101"] {
        let id = pm_types::InstrumentId::from_decimal_str(token).unwrap();
        assert_eq!(
            e.account
                .execution
                .book()
                .ledger(id)
                .unwrap()
                .inventory()
                .unwrap()
                .micros(),
            0
        );
        let asset = e.account.instrument(id).unwrap();
        assert!(asset.balances.is_none() && asset.authorizations.is_none());
    }
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    for resimulate in [false, true] {
        let e = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(e.account.automation_digest().unwrap(), digest);
        assert!(e.time_lease.is_none());
    }
}
#[test]
fn invalid_admission_cannot_register_one_token_and_identity_conflicts_latch() {
    let (_dir, mut e) = bound();
    let before = e.account.available().unwrap();
    let mut invalid = body(true);
    invalid["clobTokenIds"] = serde_json::json!(["9100", "5678"]);
    observe(&mut e, invalid, 1_000_040, 0);
    assert_eq!(e.account.instrument_ids().count(), 2);
    assert_eq!(e.account.available().unwrap(), before);
    observe(&mut e, body(true), 1_000_050, 30_001);
    assert_eq!(e.account.instrument_ids().count(), 2);
    let mut wrong = body(false);
    wrong["conditionId"] = serde_json::json!(format!("0x{}", hex::encode([9; 32])));
    observe(&mut e, wrong, 1_000_060, 0);
    observe(&mut e, body(false), 1_000_070, 0);
    let cycle = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap();
    assert!(cycle.halted && !cycle.ready(1, 1_000_070));
}
#[test]
fn closure_restart_and_metadata_age_never_restore_old_quote_authority() {
    let (_dir, mut e) = bound();
    assert!(e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .ready(1, 1_000_030));
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .ready(1, 1_030_031));
    e.automation_event(1_000_040, Source::Restart).unwrap();
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .ready(1, 1_000_040));
    observe(&mut e, body(false), 1_000_050, 0);
    let mut closed = body(false);
    closed["closed"] = serde_json::json!(true);
    observe(&mut e, closed, 1_000_060, 0);
    observe(&mut e, body(false), 1_000_070, 0);
    let cycle = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap();
    assert!(cycle.markets[&1].closed_seen && !cycle.ready(1, 1_000_070));
}

#[test]
fn qualified_clock_closes_maker_window_before_strategy_quote_deadline() {
    let (_dir, mut e) = bound();
    let clock: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    e.record_clock(crate::clocks::Event::Begin {
        at_ns: 1_076_000_000_000,
        generation: 2,
    })
    .unwrap();
    let mut round = clock["records"][2]["clock"].clone();
    round["generation"] = serde_json::json!(2);
    round["observation"]["sent_ns"] = serde_json::json!(1_076_010_000_000u64);
    round["observation"]["received_ns"] = serde_json::json!(1_076_030_000_000u64);
    round["observation"]["seconds"] = serde_json::json!(1076);
    round["observation"]["sha256"] = serde_json::json!(pm_codec::sha256(b"1076"));
    e.record_clock(serde_json::from_value(round).unwrap())
        .unwrap();
    observe(&mut e, body(false), 1_076_030, 0);
    e.automation_event(1_076_030, Source::Resume).unwrap();
    let lane = crate::strategy_runtime::Runtime::lane(&e.account, 1, Leg::Up)
        .unwrap()
        .unwrap();
    assert_eq!(lane.send_window, [false, true]);
    assert!(lane.market.quoting(lane.now));
    assert!(e.account.execution.orders().is_empty());
}
