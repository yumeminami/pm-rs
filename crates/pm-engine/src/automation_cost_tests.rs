//! Released risk is explicit, per converted leg, and independent of cash profit.
#![allow(clippy::panic)]
use super::*;
use crate::engine::tests::{redemptions as money, Directory};
use crate::runtime_control::Action;
use crate::strategy_runtime::Runtime;
use pm_types::InstrumentId;

fn positions(e: &Engine) -> Vec<pm_oms::strategy::Position> {
    // Read the policy projection through an open lane on a data-only snapshot.
    let mut view = e.account.automation_snapshot().unwrap();
    let state = view.automation.as_mut().unwrap();
    state.paused = false;
    state.now = 1_000_030;
    if let Some(runtime) = &mut view.runtime {
        runtime.paused = false;
    }
    view.lane(1, Leg::Up).unwrap().unwrap().positions
}
fn converted() -> (Directory, Engine) {
    let (dir, mut e) = redemption_tests::ready();
    let proof = money::proof(&e);
    e.record_redemption(proof).unwrap();
    (dir, e)
}
fn release(e: &mut Engine) -> bool {
    e.release_automation_cost(e.account.automation.as_ref().unwrap().now + 1)
        .unwrap()
}
fn reject(e: &mut Engine, row: crate::automation::CostRelease) {
    let before = e.account.summary(false).unwrap();
    assert!(e
        .automation_event(
            e.account.automation.as_ref().unwrap().now + 1,
            Source::ReleaseCost { release: row }
        )
        .is_err());
    assert_eq!(e.account.summary(false).unwrap(), before);
}
#[test]
fn cost_release_requires_verified_conversion_and_exact_identity_amount_once() {
    let (dir, mut e, key) = redemption_tests::requested();
    let proof = money::proof(&e);
    let instrument = e.account.automation.as_ref().unwrap().config.markets[0]
        .token(Leg::Up)
        .unwrap();
    let row = crate::automation::CostRelease {
        instrument: instrument.bytes(),
        transaction: proof.transaction,
        cost_micros: 2_002_000,
    };
    assert!(e.account.next_automation_cost_release().unwrap().is_none());
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    reject(&mut e, row.clone());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    redemption_tests::submission(&mut e, key, proof.transaction);
    assert!(e.account.next_automation_cost_release().unwrap().is_none());
    reject(&mut e, row.clone());
    e.record_redemption(proof).unwrap();
    // Compatibility: a historical conversion alone keeps the old policy cost.
    assert_eq!(positions(&e)[0].cost_micros, 3_204_000);
    assert_eq!(
        e.account.next_automation_cost_release().unwrap(),
        Some(row.clone())
    );
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    for bad in [
        crate::automation::CostRelease {
            cost_micros: 2_002_001,
            ..row.clone()
        },
        crate::automation::CostRelease {
            cost_micros: -1,
            ..row.clone()
        },
        crate::automation::CostRelease {
            transaction: [1; 32],
            ..row.clone()
        },
        crate::automation::CostRelease {
            instrument: [1; 32],
            ..row.clone()
        },
    ] {
        reject(&mut e, bad);
    }
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    let cash = e.account.execution.book().cash().unwrap();
    let funds = e.account.authorization_budget().unwrap();
    assert!(release(&mut e));
    assert_eq!(positions(&e)[0].cost_micros, 1_202_000);
    assert!(release(&mut e));
    assert_eq!(positions(&e)[0].cost_micros, 0);
    assert_eq!(e.account.execution.book().cash().unwrap(), cash);
    assert_eq!(e.account.execution.book().cash_fees().micros(), 4_000);
    assert_eq!(e.account.authorization_budget().unwrap(), funds);
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(!release(&mut e));
    reject(&mut e, row);
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    let expected = e.account.summary(false).unwrap();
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
fn cost_release_partial_and_zero_proceeds_preserve_losses_and_other_leg_risk() {
    for zero in [false, true] {
        let (dir, mut e) = redemption_tests::ready();
        let mut proof = money::proof(&e);
        for reading in &mut proof.readings {
            let mut body: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
            let logs = body["result"]["logs"].as_array_mut().unwrap();
            logs.truncate(4);
            if zero {
                // One complete leg burns five shares; both collateral transfer
                // events and the Router's reported proceeds are exactly zero.
                for log in logs {
                    if log["address"] == "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb" {
                        log["data"] = serde_json::json!(format!("0x{}", "00".repeat(32)));
                    }
                    if log["topics"][0]
                        == "0x4fd474b703f46b453536518b4cbc159dfbea6fd663233763d321a9bc8ccdf97f"
                    {
                        let value = log["data"].as_str().unwrap();
                        log["data"] = serde_json::json!(format!(
                            "{}{}",
                            value.get(..66).unwrap(),
                            "00".repeat(32)
                        ));
                    }
                }
            }
            reading.receipt = body.to_string();
        }
        e.record_redemption(proof).unwrap();
        assert!(release(&mut e));
        assert!(!release(&mut e));
        assert_eq!(positions(&e)[0].cost_micros, 1_202_000);
        assert_eq!(positions(&e)[0].down_micros, 3_000_000);
        assert_eq!(
            e.account.execution.book().cash().unwrap().micros(),
            if zero { 6_796_000 } else { 8_462_666 }
        );
        assert_eq!(e.account.execution.book().cash_fees().micros(), 4_000);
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
}
#[test]
fn cost_release_survives_execution_retirement_and_preserves_pending_financial_gates() {
    let (dir, mut e) = converted();
    e.enable_history().unwrap();
    assert!(e.account.financial_pending());
    let keys: Vec<_> = e
        .account
        .execution
        .book()
        .trades()
        .map(|(key, _)| *key)
        .collect();
    for key in keys {
        let event = e.history.retire_execution_event(&e.account, key).unwrap();
        e.record_history(event).unwrap();
    }
    assert_eq!(e.account.execution.book().len(), 0);
    assert_eq!(e.account.history.as_ref().unwrap().executions.count, 2);
    assert_eq!(positions(&e)[0].cost_micros, 3_204_000);
    assert!(release(&mut e));
    assert!(release(&mut e));
    assert_eq!(positions(&e)[0].cost_micros, 0);
    assert!(e.account.financial_pending());
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    let expected = e.account.summary(false).unwrap();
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
fn cost_release_reopens_actual_next_window_policy_room_under_tight_shared_limit() {
    let (dir, mut e) = converted();
    parameter_tests::control(&mut e, Action::Start, 1_201_000);
    let current = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters();
    let mut document = current.document.clone();
    document.reference = "tight-next-window".into();
    document.total_cost_micros = 1_000_000;
    for profile in &mut document.profiles {
        profile.base_qty_micros = 1_000_000;
    }
    e.automation_event(
        1_201_001,
        Source::Parameters {
            expected: current.hash().unwrap(),
            document: Box::new(document),
            session: 1,
            uid: 501,
            request_id: "tight-cost".into(),
        },
    )
    .unwrap();
    redemption_tests::discover(&mut e, true, 1_202_000);
    let balance = e.account.primary.balances.as_ref().unwrap().binding.clone();
    let authorization = e
        .account
        .primary
        .authorizations
        .as_ref()
        .unwrap()
        .binding
        .clone();
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in ids {
        if e.account.instrument(id).unwrap().balances.is_none() {
            e.record_balances_for(
                id,
                BalanceEvent::Bind {
                    at: 1202,
                    binding: balance.clone(),
                },
            )
            .unwrap();
            e.record_authorizations_for(
                id,
                crate::authorizations::Event::Bind {
                    at: 1202,
                    binding: authorization.clone(),
                },
            )
            .unwrap();
        }
    }
    for at in [1202, 1203] {
        money::balance(&mut e, at, at - 1001, 10_462_666, &[0, 0, 0, 0]);
    }
    money::authorize(&mut e, 1203);
    let next = e.account.automation.as_ref().unwrap().config.markets[1].clone();
    for input in [
        Source::ReferenceGap {
            symbol: Symbol::Btc,
        },
        Source::Reference {
            symbol: Symbol::Btc,
            twap: false,
            points: (1183..=1203)
                .map(|t| {
                    (
                        t * 1000,
                        100_000_000_000 + if t % 2 == 0 { 0 } else { 8_000_000 },
                    )
                })
                .collect(),
        },
        Source::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(1_200_000, 100_000_000_000)],
        },
        Source::Book {
            market: next.id,
            leg: Leg::Up,
            source_ms: 1_203_000,
            bids: vec![(4000, 20_000_000)],
            asks: vec![(6000, 20_000_000)],
        },
        Source::Book {
            market: next.id,
            leg: Leg::Down,
            source_ms: 1_203_000,
            bids: vec![(4000, 20_000_000)],
            asks: vec![(6000, 20_000_000)],
        },
    ] {
        e.automation_event(1_203_000, input).unwrap();
    }
    // The venue window requires a fresh qualified clock independently of feeds.
    // Advancing references alone must never grant a send window.
    e.record_clock(crate::clocks::Event::Begin {
        at_ns: 1_203_000_000_000,
        generation: 2,
    })
    .unwrap();
    let clock: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    let mut round = clock["records"][2]["clock"].clone();
    round["generation"] = serde_json::json!(2);
    round["observation"]["sent_ns"] = serde_json::json!(1_203_010_000_000u64);
    round["observation"]["received_ns"] = serde_json::json!(1_203_030_000_000u64);
    round["observation"]["seconds"] = serde_json::json!(1203);
    round["observation"]["sha256"] = serde_json::json!(pm_codec::sha256(b"1203"));
    e.record_clock(serde_json::from_value(round).unwrap())
        .unwrap();
    parameter_tests::control(&mut e, Action::Resume, 1_203_030);
    assert_eq!(e.account.execution.orders().len(), 2);
    assert!(
        e.account
            .lane(next.id, Leg::Up)
            .unwrap()
            .unwrap()
            .send_window[0]
    );
    assert_eq!(
        e.account
            .lane(next.id, Leg::Up)
            .unwrap()
            .unwrap()
            .cash_budget,
        0
    );
    assert!(release(&mut e));
    assert_eq!(e.account.execution.orders().len(), 2);
    assert!(release(&mut e));
    assert_eq!(
        e.account.execution.orders().len(),
        4,
        "decisions={} budget={}",
        serde_json::to_string(&e.account.automation.as_ref().unwrap().decisions).unwrap(),
        e.account
            .lane(next.id, Leg::Up)
            .unwrap()
            .unwrap()
            .cash_budget
    );
    let new: Vec<_> = e
        .account
        .execution
        .orders()
        .values()
        .filter(|o| o.input.id > 2)
        .collect();
    assert_eq!(new.len(), 2);
    assert!(new.iter().all(|o| o.input.size == "1.000000"
        && [next.up.as_str(), next.down.as_str()].contains(&o.input.token.as_str())));
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    assert_eq!(e.account.available().unwrap().0, 10_462_666 - 816_384);
    // The closed old instrument stays closed even after policy room is released.
    let old_id =
        InstrumentId::from_decimal_str(&e.account.execution.orders()[&1].input.token).unwrap();
    assert!(e.account.execution.book().converted(old_id));
    let mut old = e.account.execution.orders()[&1].input.clone();
    old.id = 5;
    assert!(e.account.reserve(&old).is_err());
    let expected = e.account.summary(false).unwrap();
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
#[cfg(feature = "fault-injection")]
#[test]
#[ignore = "external SIGKILL matrix supplies directory and operation"]
fn cost_release_process_fixture() {
    let path = std::path::PathBuf::from(std::env::var("PM_AUTO_COST_DIR").unwrap());
    match std::env::var("PM_AUTO_COST_MODE").unwrap().as_str() {
        "seed" => {
            let (dir, e) = converted();
            drop(e);
            fs::create_dir(&path).unwrap();
            fs::copy(dir.0.join(SEGMENT), path.join(SEGMENT)).unwrap();
        }
        "release" => {
            let mut e = Engine::load(&path).unwrap();
            assert!(release(&mut e));
        }
        "finish" => {
            let mut e = Engine::load(&path).unwrap();
            for _ in 0..3 {
                if !release(&mut e) {
                    return;
                }
            }
            panic!("release scheduler repeated converted instruments");
        }
        other => panic!("cost fixture mode {other}"),
    }
}
