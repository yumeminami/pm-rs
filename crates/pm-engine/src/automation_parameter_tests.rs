//! Symbol-specific decisions over one funded owner, with exact revision recovery.
#![allow(clippy::panic)]
use super::*;
use crate::engine::tests::{redemptions as money, Directory};
use crate::runtime_control::{Action, State as RuntimeState};
use crate::strategy_runtime::{parameters::Document, Runtime};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);

// The production helper reads wall time; this fixture records the same control
// and strategy transitions on its explicit historical clock.
pub(super) fn control(e: &mut Engine, action: Action, at: u64) {
    let record = crate::runtime_control::plan(
        e.account.runtime.as_ref(),
        RuntimeState {
            maintenance: false,
            session: 1,
            paused: true,
            cancel_all: false,
            action,
            actor_uid: 501,
            request_id: format!("control-{at}"),
            reason: "fixture".into(),
            at: at / 1000,
        },
    )
    .unwrap();
    append(&mut e.writer, 9, &record).unwrap();
    commit(&mut e.writer).unwrap();
    crate::runtime_control::apply(&mut e.account.runtime, &record).unwrap();
    e.automation_event(
        at,
        match action {
            Action::Start => Source::Restart,
            Action::Resume => Source::Resume,
            Action::Pause => Source::Pause,
            _ => panic!("fixture control"),
        },
    )
    .unwrap();
}
pub(super) fn ready() -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-auto-parameters-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let tokens: Vec<String> = ["1234", "5678", "9100", "9101"].map(String::from).into();
    let mut e = money::initial(
        &dir.0,
        &["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()],
        &tokens,
        "http://127.0.0.1:9",
    );
    let mut c = config();
    c.markets.push(Market {
        id: 2,
        symbol: Symbol::Eth,
        up: tokens[2].clone(),
        down: tokens[3].clone(),
        ..c.markets[0].clone()
    });
    e.automation_event(
        1_000_000,
        Source::Bind {
            config: c,
            namespace: [7; 32],
        },
    )
    .unwrap();
    control(&mut e, Action::Start, 1_000_000);
    for (symbol, market) in [(Symbol::Btc, 1), (Symbol::Eth, 2)] {
        for input in [
            Source::Reference {
                symbol,
                twap: false,
                points: (980..=1000)
                    .map(|t| {
                        (
                            t * 1000,
                            100_000_000_000 + if t % 2 == 0 { 0 } else { 8_000_000 },
                        )
                    })
                    .collect(),
            },
            Source::Reference {
                symbol,
                twap: true,
                points: vec![(1_000_000, 100_000_000_000)],
            },
            Source::Book {
                market,
                leg: Leg::Up,
                source_ms: 1_000_000,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
            Source::Book {
                market,
                leg: Leg::Down,
                source_ms: 1_000_000,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
        ] {
            e.automation_event(1_000_000, input).unwrap();
        }
    }
    (dir, e)
}
fn document(e: &Engine) -> Document {
    let mut d = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters()
        .document;
    d.reference = "two-symbol-effective-fixture".into();
    d.profiles[0].base_qty_micros = 2_000_000;
    d.profiles[1].base_qty_micros = 3_000_000;
    d.profiles[0].fee_rate_ppt = 20_000_000_000;
    d.profiles[1].fee_rate_ppt = 10_000_000_000;
    d
}
fn event(e: &Engine, expected: [u8; 32], document: Document) -> crate::automation::Event {
    let s = e.account.automation.as_ref().unwrap();
    crate::automation::Event {
        sequence: s.sequence + 1,
        at_ms: s.now + 1,
        input: Source::Parameters {
            expected,
            document: Box::new(document),
            session: 1,
            uid: 501,
            request_id: "effective-update".into(),
        },
    }
}
fn hash(e: &Engine) -> [u8; 32] {
    e.account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters()
        .hash()
        .unwrap()
}
pub(super) fn update(e: &mut Engine, d: Document) {
    e.record_automation(event(e, hash(e), d)).unwrap();
}
#[test]
fn automatic_parameters_drive_distinct_symbol_sizes_and_fees_in_one_account() {
    let (dir, mut e) = ready();
    let before = e.account.summary(false).unwrap();
    let opening = hash(&e);
    assert!(!before.contains("effective_parameters"));
    let d = document(&e);
    update(&mut e, d.clone());
    assert!(e.account.automation.as_ref().unwrap().paused);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_000_000
    );
    control(&mut e, Action::Resume, 1_000_030);
    let orders = e.account.execution.orders();
    assert_eq!(orders.len(), 4);
    for order in orders.values() {
        assert_eq!(
            order.input.size,
            if ["1234", "5678"].contains(&order.input.token.as_str()) {
                "2.000000"
            } else {
                "3.000000"
            }
        );
    }
    assert_eq!(e.account.available().unwrap().0, 5_967_232);
    assert_eq!(
        e.account
            .lane(1, Leg::Up)
            .unwrap()
            .unwrap()
            .params
            .fee_rate_ppt,
        20_000_000_000
    );
    assert_eq!(
        e.account
            .lane(2, Leg::Up)
            .unwrap()
            .unwrap()
            .params
            .fee_rate_ppt,
        10_000_000_000
    );
    let p = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters();
    assert_eq!(p.previous, Some(opening));
    assert_eq!(p.revision, 1);
    assert_eq!(p.document, d);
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
fn automatic_parameters_reject_stale_noop_and_aba_without_appending() {
    let (dir, mut e) = ready();
    let original = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .effective_parameters()
        .document;
    let first = hash(&e);
    let same = event(&e, first, original.clone());
    let bytes = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(e.record_automation(same).is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), bytes);
    let d = document(&e);
    update(&mut e, d.clone());
    update(&mut e, original);
    assert_ne!(hash(&e), first);
    let bytes = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(e.record_automation(event(&e, first, d)).is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), bytes);
    assert_eq!(
        e.account
            .automation
            .as_ref()
            .unwrap()
            .effective_parameters()
            .revision,
        2
    );
}
#[test]
fn automatic_parameters_require_current_session_pause_and_definitive_order_drain() {
    let (dir, mut e) = ready();
    control(&mut e, Action::Resume, 1_000_030);
    let d = document(&e);
    let bytes = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(e.record_automation(event(&e, hash(&e), d.clone())).is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), bytes);
    super::history_tests::sign(&mut e, 1);
    control(&mut e, Action::Pause, 1_000_040);
    let bytes = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(e.record_automation(event(&e, hash(&e), d)).is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), bytes);
    assert_eq!(
        e.account.execution.orders()[&1].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(408_192))
    );
    let (_dir, mut fresh) = ready();
    let mut stale = event(&fresh, hash(&fresh), document(&fresh));
    if let Source::Parameters { session, .. } = &mut stale.input {
        *session = 2;
    }
    assert!(fresh.record_automation(stale).is_err());
}
#[test]
fn automatic_parameters_preserve_old_positions_fees_and_refuse_cold_pending_work() {
    let (dir, mut e) = super::redemption_tests::ready();
    control(&mut e, Action::Start, 1_201_000);
    let money_before = (
        e.account.execution.book().cash().unwrap(),
        e.account.execution.book().cash_fees(),
    );
    let inventory: Vec<_> = e
        .account
        .instrument_ids()
        .map(|id| {
            e.account
                .execution
                .book()
                .ledger(id)
                .unwrap()
                .inventory()
                .unwrap()
        })
        .collect();
    let mut d = document(&e);
    d.total_cost_micros = 1;
    d.total_net_micros = 1;
    for p in &mut d.profiles {
        p.market_cost_micros = 1;
        p.market_net_micros = 1;
    }
    update(&mut e, d);
    assert_eq!(
        (
            e.account.execution.book().cash().unwrap(),
            e.account.execution.book().cash_fees()
        ),
        money_before
    );
    assert_eq!(
        e.account
            .instrument_ids()
            .map(|id| e
                .account
                .execution
                .book()
                .ledger(id)
                .unwrap()
                .inventory()
                .unwrap())
            .collect::<Vec<_>>(),
        inventory
    );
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
    let (_dir, mut e) = ready();
    e.enable_history().unwrap();
    assert!(e.account.financial_pending());
    assert!(e
        .record_automation(event(&e, hash(&e), document(&e)))
        .is_err());
}
#[test]
fn automatic_parameters_shared_cost_limit_clips_later_symbol_quotes() {
    let (_dir, mut e) = ready();
    let mut d = document(&e);
    d.total_cost_micros = 1_000_000;
    update(&mut e, d);
    control(&mut e, Action::Resume, 1_000_030);
    let held = 10_000_000 - e.account.available().unwrap().0;
    assert!(held > 0 && held <= 1_000_000);
    assert!(e
        .account
        .execution
        .orders()
        .values()
        .all(|o| o.input.token == "1234"));
}
#[test]
fn automatic_parameters_shrink_each_symbol_against_its_own_book() {
    let (_dir, mut e) = ready();
    let mut d = document(&e);
    d.profiles[0].shrink_ppt = 1_000_000_000_000;
    d.profiles[1].shrink_ppt = 0;
    update(&mut e, d);
    for (symbol, market) in [(Symbol::Btc, 1), (Symbol::Eth, 2)] {
        for input in [
            Source::ReferenceGap { symbol },
            Source::Reference {
                symbol,
                twap: false,
                points: (980..=1000)
                    .map(|t| {
                        (
                            t * 1000,
                            100_000_000_000 + if t % 2 == 0 { 0 } else { 8_000_000 },
                        )
                    })
                    .collect(),
            },
            Source::Reference {
                symbol,
                twap: true,
                points: vec![(1_000_000, 90_000_000_000)],
            },
            Source::Book {
                market,
                leg: Leg::Up,
                source_ms: 1_000_002,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
            Source::Book {
                market,
                leg: Leg::Down,
                source_ms: 1_000_002,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
        ] {
            e.automation_event(1_000_002, input).unwrap();
        }
    }
    control(&mut e, Action::Resume, 1_000_030);
    let values = &e.account.automation.as_ref().unwrap().decisions.valuations;
    assert_eq!(values[0].fair_value_ppt, Some(500_000_000_000));
    assert_eq!(values[1].fair_value_ppt, Some(1_000_000_000_000));
    assert!(e
        .account
        .execution
        .orders()
        .values()
        .all(|o| o.input.token != "9101"));
}
#[test]
#[ignore = "external SIGKILL matrix supplies its directory and operation"]
fn automatic_parameters_process_fixture() {
    let path = std::path::PathBuf::from(std::env::var("PM_AUTO_PARAMETERS_DIR").unwrap());
    match std::env::var("PM_AUTO_PARAMETERS_MODE").unwrap().as_str() {
        "seed" => {
            let (dir, e) = ready();
            drop(e);
            fs::create_dir(&path).unwrap();
            fs::copy(dir.0.join(SEGMENT), path.join(SEGMENT)).unwrap();
        }
        "configure" => {
            let mut e = Engine::load(&path).unwrap();
            let d = document(&e);
            let previous = e
                .account
                .automation
                .as_ref()
                .unwrap()
                .parameters
                .as_ref()
                .and_then(|p| p.previous);
            if let Some(expected) = previous {
                assert!(e.record_automation(event(&e, expected, d)).is_err());
            } else {
                update(&mut e, d);
            }
        }
        other => panic!("fixture mode {other}"),
    }
}
