//! Automatic cash target selection, pending/FOK transition and actual receipts.
#![allow(clippy::panic)]
use super::*;
use crate::engine::tests::{redemptions as money, Directory};
use crate::runtime_control::Action;
use crate::strategy_runtime::{
    budget::{Limits, Profile, ShareLimits},
    parameters::Document,
    Kind, Runtime,
};

fn profile() -> Profile {
    Profile {
        version: 1,
        share_limits: ShareLimits::NominalTargets,
        btc_cash_cap_micros: 0,
        eth_cash_cap_micros: 800_000,
        fee_rate_bound_ppt: 100_000_000_000,
    }
}
fn configure(e: &mut Engine) {
    let mut d = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters()
        .document;
    d.v3_budget_taker = Some(profile());
    d.profiles[1].shrink_ppt = 0;
    d.profiles[1].maker_edge_ppt = 1_000_000_000_000;
    d.profiles[1].base_qty_micros = 2_000_000;
    d.profiles[1].market_net_micros = 2_000_000;
    parameter_tests::update(e, d);
    book(e, 1_000_002, 4000, 20_000_000);
}
fn book(e: &mut Engine, now: u64, ask: u32, depth: i64) {
    e.automation_event(
        now,
        Source::Book {
            market: 2,
            leg: Leg::Up,
            source_ms: now,
            bids: vec![(1000, 20_000_000)],
            asks: vec![(ask, depth)],
        },
    )
    .unwrap();
}
fn pending() -> (Directory, Engine) {
    let (dir, mut e) = parameter_tests::ready();
    configure(&mut e);
    parameter_tests::control(&mut e, Action::Resume, 1_000_030);
    assert!(
        plans(&e).iter().any(|p| p.kind == Kind::WaitingTake),
        "{:?}",
        e.account.automation.as_ref().unwrap().decisions
    );
    (dir, e)
}
fn fok(e: &Engine) -> u64 {
    plans(e).iter().find(|p| p.kind == Kind::Fok).unwrap().id
}
fn plans(e: &Engine) -> Vec<crate::strategy_runtime::Spec> {
    serde_json::to_value(e.account.automation.as_ref().unwrap()).unwrap()["orders"]
        .as_object()
        .unwrap()
        .values()
        .map(|p| serde_json::from_value(p["spec"].clone()).unwrap())
        .collect()
}
fn take() -> (Directory, Engine, u64) {
    let (dir, mut e) = pending();
    book(&mut e, 1_000_300, 2000, 20_000_000);
    let id = fok(&e);
    (dir, e, id)
}
fn replay(dir: &Directory, e: Engine) {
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
fn automatic_budget_configuration_is_explicit_strict_and_legacy_bytes_unchanged() {
    let (_dir, e) = parameter_tests::ready();
    let original = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters()
        .document;
    let bytes = serde_json::to_vec(&original).unwrap();
    assert!(!String::from_utf8(bytes.clone())
        .unwrap()
        .contains("v3_budget_taker"));
    assert_eq!(
        serde_json::to_vec(&Document::parse(&bytes).unwrap()).unwrap(),
        bytes
    );
    let mut value = serde_json::to_value(&original).unwrap();
    value["v3_budget_taker"] = serde_json::to_value(profile()).unwrap();
    Document::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    for (field, bad) in [
        ("version", serde_json::json!(2)),
        ("share_limits", serde_json::json!("hard_maximum")),
        ("btc_cash_cap_micros", serde_json::json!(1)),
        ("fee_rate_bound_ppt", serde_json::json!(1)),
        ("unknown", serde_json::json!(true)),
    ] {
        let mut v = value.clone();
        v["v3_budget_taker"][field] = bad;
        assert!(
            Document::parse(&serde_json::to_vec(&v).unwrap()).is_err(),
            "{field}"
        );
    }
    assert!(e.account.lane(1, Leg::Up).unwrap().is_none());
}
#[test]
fn automatic_budget_rounds_cash_down_and_fits_worst_price_improvement_fees() {
    let limits = Limits {
        cash_cap: 800_000,
        fee_rate_bound: 100_000_000_000,
    };
    let p = limits
        .plan(2_000_000, 4000, 100, 1_000_000)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            p.budget.cash().micros(),
            p.budget.minimum_shares().micros(),
            p.fee_cap,
            p.hold
        ),
        (800_000, 2_000_000, 88_192, 888_192)
    );
    for available in [0, 8192, 440_001, 888_191, 888_192, i64::MAX] {
        let qty = limits.affordable(available, 4000).unwrap() / 10_000 * 10_000;
        if qty > 0 {
            if let Some(plan) = limits.plan(qty, 4000, 100, 1_000_000).unwrap() {
                assert!(plan.hold <= available && plan.budget.cash().micros() <= 800_000);
            }
        }
    }
    assert!(limits
        .plan(1_010_000, 4300, 100, 1_000_000)
        .unwrap()
        .is_some());
    assert!(limits
        .plan(1_000_000, 4310, 10, 1_000_000)
        .unwrap()
        .is_none());
    let p = limits
        .plan(1_010_000, 4300, 100, 1_000_000)
        .unwrap()
        .unwrap();
    assert_eq!(p.budget.cash().micros(), 430_000);
}
#[test]
fn automatic_budget_pending_promotes_once_and_signed_cash_survives_replay() {
    let (dir, mut e) = pending();
    let waiting = plans(&e)
        .iter()
        .find(|p| p.kind == Kind::WaitingTake)
        .unwrap()
        .id;
    let input = e.account.execution.orders()[&waiting].input.clone();
    assert!(e.account.automation_preparable(&input).is_err());
    assert_eq!(input.buy_budget.as_ref().unwrap().cash, "0.800000");
    assert_eq!(
        e.account.execution.orders()[&waiting].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(888_192))
    );
    book(&mut e, 1_000_300, 2000, 20_000_000);
    let id = fok(&e);
    assert_eq!(
        e.account.execution.orders()[&waiting].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(0))
    );
    let input = e.account.execution.orders()[&id].input.clone();
    assert!(input.size.is_empty() && !input.post_only && input.order_type == "FOK");
    assert_eq!(input.intent().unwrap().signed_shares().micros(), 2_000_000);
    history_tests::sign(&mut e, id);
    book(&mut e, 1_000_600, 2000, 20_000_000);
    assert_eq!(plans(&e).iter().filter(|p| p.kind == Kind::Fok).count(), 1);
    assert!(!e.account.lane(1, Leg::Up).unwrap().unwrap().taker_enabled);
    assert!(e.account.lane(2, Leg::Up).unwrap().unwrap().taker_enabled);
    replay(&dir, e);
}
#[test]
fn automatic_budget_checks_cash_depth_after_price_improvement() {
    let (_dir, mut e) = pending();
    book(&mut e, 1_000_300, 2000, 2_000_000); // Nominal shares fit; 0.8 cash does not.
    let s = e.account.automation.as_ref().unwrap();
    assert!(plans(&e).iter().all(|p| p.kind != Kind::Fok));
    assert!(s
        .decisions
        .steps
        .iter()
        .any(|s| s.reason.ends_with(":budget_cash_depth")));
}
#[test]
fn automatic_budget_waits_for_post_latency_depth_without_recreating_the_reservation() {
    for gap in [false, true] {
        let (_dir, mut e) = pending();
        let waiting = plans(&e)
            .iter()
            .find(|p| p.kind == Kind::WaitingTake)
            .unwrap()
            .id;
        let count = e.account.execution.orders().len();
        for now in [1_000_280, 1_000_290] {
            e.automation_event(now, Source::Clock).unwrap();
            assert_eq!(e.account.execution.orders().len(), count);
            assert_eq!(
                e.account.execution.orders()[&waiting].hold().unwrap(),
                pm_risk::Hold::Cash(pm_types::Micros::new(888_192))
            );
            assert!(e
                .account
                .automation
                .as_ref()
                .unwrap()
                .decisions
                .steps
                .iter()
                .any(|s| s.market == 2
                    && s.leg == Leg::Up
                    && s.reason == "budget_waiting_for_depth"
                    && s.operations.is_empty()));
        }
        if gap {
            e.automation_event(1_000_300, Source::BookGap { market: 2 })
                .unwrap();
            assert!(plans(&e).iter().all(|p| p.kind != Kind::Fok));
        } else {
            book(&mut e, 1_000_300, 2000, 20_000_000);
            assert_eq!(plans(&e).iter().filter(|p| p.kind == Kind::Fok).count(), 1);
        }
        assert_eq!(
            e.account.execution.orders()[&waiting].hold().unwrap(),
            pm_risk::Hold::Cash(pm_types::Micros::new(0))
        );
    }
}
#[test]
fn automatic_budget_improved_price_receipt_exceeds_target_without_false_alarm() {
    let (dir, mut e, id) = take();
    let hash = history_tests::sign(&mut e, id);
    money::fill(&mut e, id, hash, "9100", 4_000_000, 800_000, 50_000);
    let cash = e.account.execution.book().cash().unwrap();
    assert_eq!(cash.micros(), 9_150_000);
    assert!(!e.account.alarm);
    assert_eq!(
        e.account.execution.orders()[&id].executed().gross,
        4_000_000
    );
    money::fill(&mut e, id, hash, "9100", 4_000_000, 800_000, 50_000);
    assert_eq!(e.account.execution.book().cash().unwrap(), cash);
    assert_eq!(
        e.account.execution.orders()[&id].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(0))
    );
    replay(&dir, e);
}
#[test]
fn automatic_budget_real_cash_or_fee_violation_is_booked_then_alarms() {
    for (cash, fee) in [(800_001, 0), (800_000, 88_193)] {
        let (_dir, mut e, id) = take();
        let hash = history_tests::sign(&mut e, id);
        money::fill(&mut e, id, hash, "9100", 4_000_000, cash, fee);
        assert!(e.account.alarm);
        assert_eq!(
            e.account.execution.book().cash().unwrap().micros(),
            10_000_000 - i64::try_from(cash).unwrap() - i64::try_from(fee).unwrap()
        );
    }
}
#[test]
fn automatic_budget_shares_one_cost_limit_with_btc_makers() {
    let (_dir, mut e) = parameter_tests::ready();
    configure(&mut e);
    let mut d = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters()
        .document;
    d.total_cost_micros = 1_000_000;
    parameter_tests::update(&mut e, d);
    parameter_tests::control(&mut e, Action::Resume, 1_000_030);
    assert!(e.account.lane(2, Leg::Up).unwrap().unwrap().taker_enabled);
    assert!(plans(&e).iter().all(|p| p.kind == Kind::Maker));
    let held = 10_000_000 - e.account.available().unwrap().0;
    assert!(held > 800_000 && held <= 1_000_000);
}
#[test]
fn automatic_budget_profile_rejects_non_v3_owner_without_appending() {
    let (dir, mut e) = crate::engine::tests::portfolio::ready();
    seed(&mut e, false);
    parameter_tests::control(&mut e, Action::Start, 1_000_000);
    let applied = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters();
    let mut document = applied.document.clone();
    document.v3_budget_taker = Some(profile());
    let bytes = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(e
        .automation_event(
            1_000_001,
            Source::Parameters {
                expected: applied.hash().unwrap(),
                document: Box::new(document),
                session: 1,
                uid: 501,
                request_id: "wrong-protocol".into()
            }
        )
        .is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), bytes);
}
#[test]
fn automatic_budget_taken_survives_retirement_and_a_late_archived_receipt() {
    for late in [false, true] {
        let (dir, mut e, id) = take();
        let hash = history_tests::sign(&mut e, id);
        if late {
            e.record_reply(history_tests::cancel_reply(&e, id)).unwrap();
            assert!(!e.account.lane(2, Leg::Up).unwrap().unwrap().taken);
        } else {
            money::fill(&mut e, id, hash, "9100", 4_000_000, 800_000, 50_000);
        }
        e.enable_history().unwrap();
        let event = e.history.retire_event(&e.account, id).unwrap();
        e.record_history(event).unwrap();
        assert!(!e.account.execution.orders().contains_key(&id));
        assert_eq!(e.account.lane(2, Leg::Up).unwrap().unwrap().taken, !late);
        if late {
            let proof = money::fill_receipt(&e, id, hash, "9100", 4_000_000, 800_000, 50_000);
            e.apply_receipt(id, proof.clone()).unwrap();
            e.apply_receipt(id, proof).unwrap();
        }
        assert_eq!(
            e.account.execution.book().cash().unwrap().micros(),
            9_150_000
        );
        assert!(e.account.lane(2, Leg::Up).unwrap().unwrap().taken);
        assert_eq!(
            e.account.automation.as_ref().unwrap().view()["budget_taken_instruments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        replay(&dir, e);
    }
}
#[test]
#[ignore = "external SIGKILL matrix supplies its directory and operation"]
fn automatic_budget_process_fixture() {
    let path = std::path::PathBuf::from(std::env::var("PM_AUTO_BUDGET_DIR").unwrap());
    match std::env::var("PM_AUTO_BUDGET_MODE").unwrap().as_str() {
        "archive-seed" => {
            let (dir, mut e, id) = take();
            let hash = history_tests::sign(&mut e, id);
            money::fill(&mut e, id, hash, "9100", 4_000_000, 800_000, 50_000);
            e.enable_history().unwrap();
            drop(e);
            fs::rename(&dir.0, path).unwrap();
        }
        "archive" => {
            let mut e = Engine::load(&path).unwrap();
            if let Some(id) = plans(&e).iter().find(|p| p.kind == Kind::Fok).map(|p| p.id) {
                let event = e.history.retire_event(&e.account, id).unwrap();
                e.record_history(event).unwrap();
            }
            assert!(e.account.lane(2, Leg::Up).unwrap().unwrap().taken);
        }
        "seed" | "legacy-seed" => {
            let (dir, e) = if std::env::var("PM_AUTO_BUDGET_MODE").unwrap() == "seed" {
                pending()
            } else {
                parameter_tests::ready()
            };
            drop(e);
            fs::create_dir(&path).unwrap();
            fs::copy(dir.0.join(SEGMENT), path.join(SEGMENT)).unwrap();
        }
        "promote" | "finish" => {
            let mut e = Engine::load(&path).unwrap();
            if !plans(&e).iter().any(|p| p.kind == Kind::Fok) {
                book(&mut e, 1_000_300, 2000, 20_000_000);
            }
            if std::env::var("PM_AUTO_BUDGET_MODE").unwrap() == "finish" {
                let id = fok(&e);
                if e.account.execution.orders()[&id].executed().gross == 0 {
                    let hash = history_tests::sign(&mut e, id);
                    money::fill(&mut e, id, hash, "9100", 4_000_000, 800_000, 50_000);
                    e.automation_event(1_000_400, Source::Pause).unwrap();
                }
            }
        }
        other => panic!("fixture mode {other}"),
    }
}
