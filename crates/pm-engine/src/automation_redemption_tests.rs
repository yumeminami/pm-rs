//! Resolved automatic markets export stable work; actual receipts alone return cash.
#![allow(clippy::panic)]
use super::*;
use crate::automation::cycle::Input as CycleInput;
use crate::engine::tests::{redemptions as money, Directory};
use crate::redemption_work::{Event as WorkEvent, Record as WorkRecord, Submission};
use pm_feeds::{LifecycleReply, LifecycleRequest};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn tokens() -> Vec<String> {
    money::fixture()["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().into())
        .collect()
}
fn policy() -> crate::strategy_runtime::lifecycle::Policy {
    crate::strategy_runtime::lifecycle::Policy {
        version: 2,
        symbols: vec![Symbol::Btc],
        gamma_origin: "http://127.0.0.1:7".into(),
        data_origin: "http://127.0.0.1:8".into(),
        book_provider: [8; 32],
        quote_delay_s: 0,
        quote_cutoff_s: 20,
        settlement_delay_ms: 1000,
        btc5_trial_start_s: None,
        dual_mm_btc5: None,
        wvm_btc5: None,
    }
}
fn metadata(next: bool) -> serde_json::Value {
    let ids = if next {
        let token = money::fixture()["next_token"].as_str().unwrap().to_owned();
        let mut other = pm_types::InstrumentId::from_decimal_str(&token)
            .unwrap()
            .bytes();
        other[31] = 1;
        let mut buffer = [0; 78];
        vec![
            token,
            pm_types::InstrumentId::new(other)
                .unwrap()
                .write_decimal(&mut buffer)
                .unwrap()
                .into(),
        ]
    } else {
        tokens()
    };
    serde_json::json!({"id":if next {"2"} else {"1"}, "slug":if next {"btc-updown-5m-1200"} else {"btc-updown-5m-900"},
        "conditionId":format!("0x{}",hex::encode([if next {4} else {3};32])), "version":"v2", "outcomes":["Up","Down"],
        "outcomePrices":["0.5","0.5"], "positionIds":ids,"negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1",
        "endDate":if next {"1970-01-01T00:25:00Z"} else {"1970-01-01T00:20:00Z"},
        "active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false})
}
fn reply(e: &mut Engine, request: LifecycleRequest, body: serde_json::Value, at: u64) {
    e.automation_event(
        at,
        Source::Cycle {
            source: Box::new(CycleInput::Reply {
                reply: LifecycleReply {
                    request,
                    status: 200,
                    body: body.to_string(),
                    fault: None,
                },
                received_ms: at,
                age_ms: 0,
                resolution_evidence: None,
            }),
        },
    )
    .unwrap();
}
pub(super) fn discover(e: &mut Engine, next: bool, at: u64) {
    let body = metadata(next);
    reply(
        e,
        LifecycleRequest::Discover {
            slug: body["slug"].as_str().unwrap().into(),
        },
        body,
        at,
    );
}
fn resolve(e: &mut Engine, at: u64, payouts: [i64; 2]) {
    reply(
        e,
        LifecycleRequest::Resolve { condition: [3; 32] },
        serde_json::json!({"data":[{
        "condition_id":format!("0x{}",hex::encode([3;32])),"status":"resolved","payouts":payouts,
        "resolved_at":"1970-01-01T00:20:00Z","resolved_block":200,"transaction_hash":format!("0x{}","99".repeat(32)),
        "log_index":"1","market_type":"BINARY","resolution_source":"reported"}]}),
        at,
    );
}
pub(in crate::engine) fn ready() -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-redemption-work-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let tokens = tokens();
    let mut e = money::initial(
        &dir.0,
        &["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()],
        &tokens,
        "http://127.0.0.1:9",
    );
    let mut config = config();
    config.params.base_qty_micros = 5_000_000;
    let market = &mut config.markets[0];
    market.start_s = 900;
    market.quote_start_s = 900;
    market.quote_end_s = 1180;
    market.up = tokens[0].clone();
    market.down = tokens[1].clone();
    seed_config(&mut e, false, config);
    e.automation_event(
        1_000_000,
        Source::Cycle {
            source: Box::new(CycleInput::Start { policy: policy() }),
        },
    )
    .unwrap();
    discover(&mut e, false, 1_000_000);
    e.automation_event(
        1_000_000,
        Source::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(900_000, 100_000_000_000)],
        },
    )
    .unwrap();
    let clock: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    for row in clock["records"].as_array().unwrap().iter().take(3) {
        e.record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
            .unwrap();
    }
    e.automation_event(1_000_030, Source::Resume).unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    let a = super::history_tests::sign(&mut e, 1);
    let b = super::history_tests::sign(&mut e, 2);
    e.automation_event(1_000_030, Source::Pause).unwrap();
    // Actual strategy maker orders reserve an 8,192-micro fee cushion each.
    money::fill(&mut e, 1, a, &tokens[0], 5_000_000, 2_000_000, 2_000);
    money::fill(&mut e, 2, b, &tokens[1], 3_000_000, 1_200_000, 2_000);
    assert!(
        !e.account.alarm && !e.account.financial_pending(),
        "alarm={} pending={}",
        e.account.alarm,
        e.account.financial_pending()
    );
    for at in [1200, 1201] {
        money::balance(&mut e, at, at - 1002, 6_796_000, &[5_000_000, 3_000_000]);
    }
    assert!(
        e.account.balance_budget().unwrap().is_some(),
        "{}",
        serde_json::to_string(&e.account.primary.balances.as_ref().unwrap().view()).unwrap()
    );
    (dir, e)
}
pub(in crate::engine) fn requested() -> (Directory, Engine, [u8; 32]) {
    let (dir, mut e) = ready();
    resolve(&mut e, 1_201_000, [333333, 666667]);
    assert!(e.request_redemption(1201).unwrap());
    let key = e.account.redemption_work[&1].key;
    (dir, e, key)
}
pub(in crate::engine) fn submission(e: &mut Engine, key: [u8; 32], tx: [u8; 32]) {
    e.record_redemption_work(WorkEvent::Result {
        key,
        submitted: Submission {
            transaction: tx,
            at: 1202,
            uid: 501,
            approval: "test-approved".into(),
        },
    })
    .unwrap();
}

#[test]
fn durable_requests_require_resolution_whole_fresh_balances_and_session_reads() {
    let (dir, mut e) = ready();
    assert!(!e.request_redemption(1201).unwrap());
    let before = e.account.execution.book().cash().unwrap();
    resolve(&mut e, 1_201_000, [333333, 666667]);
    assert!(!e.request_redemption(1232).unwrap());
    assert!(e.request_redemption(1201).unwrap());
    let key = e.account.redemption_work[&1].key;
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(!e.request_redemption(1201).unwrap());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    assert_eq!(
        e.account.redemption_exports(1201)["requests"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(e.account.redemption_exports(1232)["requests"]
        .as_array()
        .unwrap()
        .is_empty());
    let old = e.account.execution.orders()[&1].input.clone();
    let mut new = old;
    new.id = 3;
    assert!(e.account.reserve(&new).is_err());
    // The session boundary itself, not elapsed wall time, revokes old readings.
    e.runtime_control(
        crate::runtime_control::Action::Start,
        501,
        "restart",
        "test restart",
    )
    .unwrap();
    assert!(e.account.redemption_exports(1201)["requests"]
        .as_array()
        .unwrap()
        .is_empty());
    money::balance(&mut e, 1201, 199, 6_796_000, &[5_000_000, 3_000_000]);
    assert_eq!(
        e.account.redemption_exports(1201)["requests"][0]["request_id"],
        hex::encode(key)
    );
    assert_eq!(e.account.execution.book().cash().unwrap(), before);
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .automation_digest()
            .unwrap(),
        digest
    );
}

#[test]
fn result_is_not_money_and_verified_conversion_restores_next_market_cash() {
    let (dir, mut e, key) = requested();
    let proof = money::proof(&e);
    assert!(e.record_redemption(proof.clone()).is_err());
    let cash = e.account.execution.book().cash().unwrap();
    submission(&mut e, key, proof.transaction);
    assert_eq!(e.account.execution.book().cash().unwrap(), cash);
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    submission(&mut e, key, proof.transaction);
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    assert!(e.account.redemption_exports(1202)["requests"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!e.redemption_result(key, [1; 32], 501, "other").unwrap());
    let decision = e.account.checked_redemption(&proof).unwrap();
    let mut wrong = decision.clone();
    wrong.positions[0].shares_micros -= 1;
    assert!(e.account.requested_redemption(key, &wrong).is_err());
    e.record_redemption(proof.clone()).unwrap();
    assert!(e
        .account
        .redemption_complete(e.account.redemption_work(key).unwrap()));
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    e.record_redemption(proof).unwrap();
    discover(&mut e, true, 1_202_000);
    let ids: Vec<_> = e.account.instrument_ids().collect();
    let balance_binding = e.account.primary.balances.as_ref().unwrap().binding.clone();
    let auth_binding = e
        .account
        .primary
        .authorizations
        .as_ref()
        .unwrap()
        .binding
        .clone();
    for id in ids {
        if e.account.instrument(id).unwrap().balances.is_none() {
            e.record_balances_for(
                id,
                BalanceEvent::Bind {
                    at: 1202,
                    binding: balance_binding.clone(),
                },
            )
            .unwrap();
            e.record_authorizations_for(
                id,
                crate::authorizations::Event::Bind {
                    at: 1202,
                    binding: auth_binding.clone(),
                },
            )
            .unwrap();
        }
    }
    for at in [1202, 1203] {
        money::balance(&mut e, at, at - 1001, 10_462_666, &[0, 0, 0, 0]);
    }
    money::authorize(&mut e, 1203);
    let next = money::fixture()["next_token"].as_str().unwrap().to_owned();
    assert_eq!(
        e.account
            .spendable_for(pm_types::InstrumentId::from_decimal_str(&next).unwrap())
            .unwrap()
            .0,
        10_462_666
    );
    let mut next_input = e.account.execution.orders()[&1].input.clone();
    next_input.id = 3;
    next_input.token = next;
    next_input.size = "20".into();
    assert!(e.account.reserve(&next_input).is_ok());
    let expected = e.account.summary(false).unwrap();
    assert_eq!(expected, e.account.reference_summary(false).unwrap());
    drop(e);
    for resimulate in [false, true] {
        assert_eq!(
            Engine::load_mode(&dir.0, resimulate)
                .unwrap()
                .account
                .summary(false)
                .unwrap(),
            expected
        );
    }
}

#[test]
fn forged_request_and_conflicting_public_resolution_never_create_spendable_cash() {
    let (dir, mut e) = ready();
    resolve(&mut e, 1_201_000, [333333, 666667]);
    let mut request = e.account.redemption_request(1, 1201).unwrap();
    request.positions[0].shares_micros -= 1;
    let record = WorkRecord {
        redemption_work_version: 1,
        event: WorkEvent::Request { request },
    };
    let old = e.account.summary(false).unwrap();
    assert!(e.account.apply_redemption_work(&record).is_err());
    assert_eq!(e.account.summary(false).unwrap(), old);
    resolve(&mut e, 1_202_000, [1_000_000, 0]);
    assert!(!e.request_redemption(1202).unwrap());
    assert!(
        e.account
            .automation
            .as_ref()
            .unwrap()
            .cycle
            .as_ref()
            .unwrap()
            .halted
    );
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        6_796_000
    );
    drop(e);
    assert!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .automation
            .as_ref()
            .unwrap()
            .cycle
            .as_ref()
            .unwrap()
            .halted
    );
}

#[cfg(feature = "fault-injection")]
#[test]
#[ignore = "process oracle supplies its own directory and operation"]
fn redemption_work_process_fixture() {
    let path = std::path::PathBuf::from(std::env::var("PM_REDEMPTION_WORK_DIR").unwrap());
    let mode = std::env::var("PM_REDEMPTION_WORK_MODE").unwrap();
    if mode == "seed" {
        let (dir, e) = ready();
        drop(e);
        fs::create_dir(&path).unwrap();
        fs::copy(dir.0.join(SEGMENT), path.join(SEGMENT)).unwrap();
        return;
    }
    let mut e = Engine::load(&path).unwrap();
    match mode.as_str() {
        "resolve" => resolve(&mut e, 1_201_000, [333333, 666667]),
        "request" => {
            e.request_redemption(1201).unwrap();
        }
        "result" => {
            let key = e.account.redemption_work[&1].key;
            let tx = money::proof(&e).transaction;
            submission(&mut e, key, tx);
        }
        "money" => {
            e.record_redemption(money::proof(&e)).unwrap();
        }
        other => panic!("unknown fixture operation {other}"),
    }
}

#[test]
fn previously_confirmed_other_leg_cannot_complete_new_work() {
    let (dir, mut e) = ready();
    // Before an outbox request, the existing external importer can convert one
    // whole position. The remaining position must get its own verified result.
    let mut proof = money::proof(&e);
    for reading in &mut proof.readings {
        let mut body: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        body["result"]["logs"].as_array_mut().unwrap().truncate(4);
        reading.receipt = body.to_string();
    }
    e.record_redemption(proof.clone()).unwrap();
    for at in [1202, 1203] {
        money::balance(&mut e, at, at - 1001, 8_462_666, &[0, 3_000_000]);
    }
    resolve(&mut e, 1_203_000, [333333, 666667]);
    assert!(e.request_redemption(1203).unwrap());
    let work = &e.account.redemption_work[&1];
    assert_eq!(work.request.positions.len(), 1);
    assert!(work
        .request
        .instruments
        .contains(&e.account.primary.id.bytes()));
    let key = work.key;
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(!e
        .redemption_result(key, proof.transaction, 501, "wrong-prior-transaction")
        .unwrap());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    assert!(!e
        .account
        .redemption_complete(e.account.redemption_work(key).unwrap()));
    let mut old_leg = e.account.execution.orders()[&1].input.clone();
    old_leg.id = 3;
    assert!(e.account.reserve(&old_leg).is_err());
    let expected = e.account.summary(false).unwrap();
    drop(e);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        expected
    );
}

#[test]
fn unresolved_backlog_cannot_displace_current_window_discovery() {
    let (_dir, e) = ready();
    let mut cycle = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .clone();
    let template = cycle.markets[&1].clone();
    cycle.policy.symbols.push(Symbol::Eth);
    for id in 2u64..=128 {
        let mut market = template.clone();
        market.metadata.condition = pm_codec::sha256(&id.to_le_bytes());
        cycle.markets.insert(id, market);
    }
    let mut seen = std::collections::BTreeSet::new();
    for cursor in 0..256 {
        let requests = cycle.requests(1_201_000, cursor).unwrap();
        assert_eq!(&requests[..4], cycle.policy.discovery(1_201_000).unwrap());
        assert_eq!(requests.len(), 5);
        let LifecycleRequest::Resolve { condition } = requests[4] else {
            panic!("resolution slot");
        };
        seen.insert(condition);
    }
    assert_eq!(seen.len(), 128);
    assert_eq!(cycle.requests(1_199_000, 0).unwrap().len(), 4);
}

#[cfg(unix)]
#[test]
fn wvm_zero_payout_requires_closed_market_and_redeemed_winner() {
    let (_dir, mut engine) = ready();
    resolve(&mut engine, 1_201_000, [1_000_000, 0]);
    let account = &mut engine.account;
    let state = account.automation.as_mut().unwrap();
    state.config.policy = "wvm-btc5-v1".into();
    state.cycle.as_mut().unwrap().policy.wvm_btc5 = Some(
        serde_json::from_str(include_str!(
            "../../../examples/wvm-btc5-paper-aligned-risk.json"
        ))
        .unwrap(),
    );
    let winner = state.config.markets[0].token(Leg::Up).unwrap();
    let loser = state.config.markets[0].token(Leg::Down).unwrap();
    assert_eq!(account.wvm_custody_cut(loser).unwrap(), None);
    let redeemed = pm_types::Micros::new(5_000_000);
    account
        .execution
        .convert_inventory(&[(winner, redeemed)], redeemed)
        .unwrap();
    let cash = account.execution.book().settled_cash();
    assert_eq!(account.wvm_custody_cut(loser).unwrap(), Some(200));
    assert_eq!(
        account
            .execution
            .book()
            .ledger(loser)
            .unwrap()
            .settled_shares()
            .micros(),
        3_000_000
    );
    assert_eq!(account.execution.book().settled_cash(), cash);
    let tracked = account
        .automation
        .as_mut()
        .unwrap()
        .cycle
        .as_mut()
        .unwrap()
        .markets
        .get_mut(&1)
        .unwrap();
    tracked.resolution.as_mut().unwrap().payouts_micros = [500_000, 500_000];
    assert_eq!(account.wvm_custody_cut(loser).unwrap(), None);
    let tracked = account
        .automation
        .as_mut()
        .unwrap()
        .cycle
        .as_mut()
        .unwrap()
        .markets
        .get_mut(&1)
        .unwrap();
    tracked.resolution = None;
    assert_eq!(account.wvm_custody_cut(loser).unwrap(), None);
}
