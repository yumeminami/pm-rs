//! Real account pre/post amounts, replay and unsigned capability boundaries.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use crate::strategy_runtime::config::{Config, Leg, Market, Params, Symbol};
#[path = "automation_budget_tests.rs"]
mod budget_tests;
#[path = "automation_cost_tests.rs"]
mod cost_tests;
#[path = "automation_cycle_tests.rs"]
mod cycle_tests;
#[path = "automation_digest_tests.rs"]
mod digest_tests;
#[path = "authenticated_history_tests.rs"]
mod history_tests;
#[path = "authenticated_market_history_tests.rs"]
mod market_history_tests;
#[path = "automation_parameter_tests.rs"]
mod parameter_tests;
#[path = "automation_redemption_tests.rs"]
pub(in crate::engine) mod redemption_tests;
#[path = "automation_stream_tests.rs"]
mod stream_tests;

fn config() -> Config {
    Config {
        paired_version: 1,
        policy: "r4-local-fixed-v1".into(),
        parameter_ref: "test".into(),
        cash_micros: 10_000_000,
        optimistic: false,
        markets: vec![Market {
            id: 1,
            symbol: Symbol::Btc,
            start_s: 1000,
            quote_start_s: 1000,
            quote_end_s: 1300,
            up: "1234".into(),
            down: "5678".into(),
            tick_pips: 100,
            min_qty_micros: 1_000_000,
        }],
        params: Params {
            shrink_ppt: 1_000_000_000_000,
            delta_ppt: 20_000_000_000,
            maker_edge_ppt: 50_000_000_000,
            taker_edge_ppt: 50_000_000_000,
            fee_rate_ppt: 64_000_000_000,
            base_qty_micros: 1_000_000,
            market_net_micros: 100_000_000,
            market_cost_micros: 100_000_000,
            total_net_micros: 200_000_000,
            total_cost_micros: 100_000_000,
        },
    }
}
fn seed(e: &mut Engine, resume: bool) {
    seed_config(e, resume, config());
}
fn seed_config(e: &mut Engine, resume: bool, config: Config) {
    e.automation_event(
        1_000_000,
        Source::Bind {
            config,
            namespace: [7; 32],
        },
    )
    .unwrap();
    for input in [
        Source::Reference {
            symbol: Symbol::Btc,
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
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(1_000_000, 100_000_000_000)],
        },
        Source::Book {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_000_000,
            bids: vec![(4000, 20_000_000)],
            asks: vec![(6000, 20_000_000)],
        },
        Source::Book {
            market: 1,
            leg: Leg::Down,
            source_ms: 1_000_000,
            bids: vec![(4000, 20_000_000)],
            asks: vec![(6000, 20_000_000)],
        },
    ] {
        e.automation_event(1_000_000, input).unwrap();
    }
    if resume {
        e.automation_event(1_000_000, Source::Resume).unwrap();
    }
}
#[test]
fn strategy_uses_real_shared_funds_and_replays_without_running_policy() {
    let (dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    assert_eq!(e.account.execution.orders().len(), 2);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_000_000
    );
    assert!(e
        .account
        .execution
        .orders()
        .values()
        .all(|o| o.unsigned && o.input.post_only));
    let held: i64 = e
        .account
        .execution
        .orders()
        .values()
        .map(|o| match o.hold().unwrap() {
            pm_risk::Hold::Cash(c) => c.micros(),
            _ => 0,
        })
        .sum();
    assert_eq!(held, 816_384); // Two 1-share bids at 0.40, each with 8,192 rounding cushion.
    assert_eq!(e.account.available().unwrap().0, 10_000_000 - held);
    assert_eq!(
        e.account.authorization_budget().unwrap().unwrap().cash,
        5_000_000 - held
    );
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    let e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.automation_digest().unwrap(), digest);
    drop(e);
    let e = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(e.account.automation_digest().unwrap(), digest);
}
#[test]
fn planned_hold_exclusion_cannot_overfund_or_upgrade_an_abandoned_order() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    let input = e.account.execution.orders()[&1].input.clone();
    let before = e.account.available().unwrap();
    e.account.reserve(&input).unwrap();
    assert_eq!(e.account.available().unwrap(), before);
    e.account.prepared(input.clone(), [42; 32]).unwrap();
    assert!(!e.account.execution.orders()[&1].unsigned);
    assert_eq!(e.account.available().unwrap(), before);
    assert!(e.account.reserve(&input).is_err());
    e.automation_event(1_000_001, Source::Pause).unwrap();
    assert_eq!(
        e.account.execution.orders()[&1].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(408_192))
    );
    assert_eq!(
        e.account.execution.orders()[&2].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(0))
    );
    let input = e.account.execution.orders()[&2].input.clone();
    assert!(e.account.prepared(input, [43; 32]).is_err());
}
#[test]
fn unsigned_orders_cannot_receive_financial_evidence_or_external_lookups() {
    let (dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    let bytes = fs::read(dir.0.join(SEGMENT)).unwrap();
    let record = DiscoveryRecord::Start { id: 1 };
    assert!(e.account.apply_discovery(&record).is_err());
    assert!(e.record_discovery(record).is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), bytes);
    let missing = dir.0.join("must-not-read-credentials-or-providers");
    assert!(matches!(
        e.sync_trades(1, &missing, &missing),
        Err(Error::Invalid("unsigned order has no exchange evidence"))
    ));
    assert!(matches!(
        e.settle(1, "not-a-transaction", &missing),
        Err(Error::Invalid("unsigned order has no exchange evidence"))
    ));
    let key = pm_ledger::ExecutionKey::new(pm_types::IntentId::new(1).unwrap(), b"unsigned-fill")
        .unwrap();
    let fact = crate::account::ExecutionFact {
        instrument: e.account.primary.id,
        key,
        execution: pm_ledger::Execution::new(
            pm_types::Side::Buy,
            pm_types::Micros::new(420_000),
            pm_types::Qty::new(1_000_000).unwrap(),
            pm_types::Micros::new(0),
            pm_types::Micros::new(0),
        )
        .unwrap(),
        state: pm_ledger::Settlement::Final,
        evidence: pm_ledger::Evidence::Direct,
    };
    assert!(e.account.execution.observe(fact).is_err());
    let obs = Observation {
        response_seq: 1,
        id: 1,
        state: "live".into(),
        matched: 0,
        alarm: false,
        definitive: false,
    };
    assert!(e.account.observe(&obs).is_err());
    let input = e.account.execution.orders()[&1].input.clone();
    assert!(e
        .place(Transport::Mock("127.0.0.1:9".parse().unwrap()), input)
        .is_err());
}
#[test]
fn restart_discards_only_unsigned_work_and_keeps_allocated_ids() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    let input = e.account.execution.orders()[&1].input.clone();
    e.account.prepared(input, [42; 32]).unwrap();
    e.automation_event(1_000_001, Source::Restart).unwrap();
    assert!(e.account.automation.as_ref().unwrap().paused);
    assert_eq!(e.account.automation.as_ref().unwrap().next_id, 3);
    assert_eq!(e.account.available().unwrap().0, 9_591_808);
    e.automation_event(1_000_002, Source::Resume).unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    assert!(e
        .account
        .automation
        .as_ref()
        .unwrap()
        .decisions
        .valuations
        .iter()
        .all(|v| v.fair_value_ppt.is_none()));
}
#[test]
fn invalid_input_or_decision_changes_never_publish_a_partial_preview() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, false);
    let before = e.account.automation_digest().unwrap();
    let sequence = e.account.automation.as_ref().unwrap().sequence + 1;
    let bad = Event {
        sequence,
        at_ms: 1_000_000,
        input: Source::Book {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_000_001,
            bids: vec![],
            asks: vec![],
        },
    };
    assert!(e.account.plan_automation(bad).is_err());
    assert_eq!(e.account.automation_digest().unwrap(), before);
    let (_, record) = e
        .account
        .plan_automation(Event {
            sequence,
            at_ms: 1_000_000,
            input: Source::Resume,
        })
        .unwrap();
    for bad in 0..6 {
        let mut damaged = record.clone();
        match bad {
            0 => damaged.automation_version = 3,
            1 => damaged.before = [0; 32],
            2 => damaged.after = [0; 32],
            3 => damaged.decisions.valuations[0].reason = "x".repeat(65),
            4 => damaged.decisions.valuations[0].market = 999,
            _ => damaged.decisions.steps[0].reason = "x".repeat(129),
        }
        for resimulate in [false, true] {
            assert!(e.account.apply_automation(&damaged, resimulate).is_err());
            assert_eq!(e.account.automation_digest().unwrap(), before);
        }
    }
}

#[test]
fn resimulation_checks_policy_even_when_a_different_record_has_valid_digests() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, false);
    let before = e.account.automation_digest().unwrap();
    let (mut next, mut record) = e
        .account
        .plan_automation(Event {
            sequence: e.account.automation.as_ref().unwrap().sequence + 1,
            at_ms: 1_000_000,
            input: Source::Clock,
        })
        .unwrap();
    // A bounded, well-formed recorded decision may still differ from policy.
    record.decisions.valuations[0].reason = "different-policy-output".into();
    next.automation.as_mut().unwrap().decisions = record.decisions.clone();
    record.after = next.automation_digest().unwrap();
    assert!(e.account.apply_automation(&record, true).is_err());
    assert_eq!(e.account.automation_digest().unwrap(), before);
    e.account.apply_automation(&record, false).unwrap();
    assert_eq!(e.account.automation_digest().unwrap(), record.after);
}

#[test]
fn compatible_seed_clock_and_resume_journal_recovers_and_resimulates_as_v1() {
    let (dir, mut e) = super::super::tests::portfolio::ready();
    let mut frozen = e.account.automation_snapshot().unwrap();
    seed(&mut e, false);
    for input in [Source::Clock, Source::Resume] {
        let event = Event {
            sequence: e.account.automation.as_ref().unwrap().sequence + 1,
            at_ms: 1_000_000,
            input,
        };
        let (_, planned) = e.account.plan_automation(event.clone()).unwrap();
        assert_eq!(planned.automation_version, 1);
        e.record_automation(event).unwrap();
    }
    let expected = e.account.automation_digest().unwrap();
    {
        let mut reader = pm_journal::FrameReader::new(e.writer.journal_reader().unwrap());
        let mut count = 0;
        while let Some(frame) = reader.next_record().unwrap() {
            if frame.header.kind == 13 {
                let ReconcileRecord::Automation(record) = parse(frame.payload).unwrap() else {
                    continue;
                };
                // Frozen readers reject every other version before replaying the
                // operations with legacy ingestion and checking the after digest.
                require(
                    record.automation_version == 1
                        && record.before == frozen.automation_digest().unwrap(),
                    "automation record predecessor",
                )
                .unwrap();
                frozen.apply_automation(&record, false).unwrap();
                count += 1;
            }
        }
        assert_eq!(count, 7);
    }
    assert_eq!(frozen.automation_digest().unwrap(), expected);
    drop(e);
    let recovered = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(recovered.account.automation_digest().unwrap(), expected);
}

#[test]
fn signed_makers_with_stale_depth_after_grace_require_v2() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    for (id, hash) in [(1, 42), (2, 43)] {
        let input = e.account.execution.orders()[&id].input.clone();
        e.account.prepared(input, [hash; 32]).unwrap();
    }
    let event = Event {
        sequence: e.account.automation.as_ref().unwrap().sequence + 1,
        at_ms: 1_005_001,
        input: Source::Clock,
    };
    let (next, record) = e.account.plan_automation(event).unwrap();
    assert_eq!(record.automation_version, 2);

    let mut legacy = record.clone();
    legacy.automation_version = 1;
    let mut recovered = e.account.automation_snapshot().unwrap();
    recovered.apply_automation(&legacy, false).unwrap();
    assert_eq!(recovered.automation_digest().unwrap(), record.after);

    assert!(matches!(
        e.account.apply_automation(&legacy, true),
        Err(crate::Error::Invalid(
            "automation policy resimulation differs"
        ))
    ));
    e.account.apply_automation(&record, true).unwrap();
    assert_eq!(e.account.automation_digest().unwrap(), record.after);
    assert_eq!(next.automation_digest().unwrap(), record.after);
}

#[test]
fn recovery_drops_the_verified_predecessor_across_other_record_kinds() {
    let (dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, false);
    e.runtime_control(
        crate::runtime_control::Action::Start,
        0,
        "recovery-test",
        "test session",
    )
    .unwrap();
    e.writer.rotate_segment().unwrap();
    e.automation_event(
        e.account.automation.as_ref().unwrap().now + 1,
        Source::Clock,
    )
    .unwrap();
    e.writer.rotate_segment().unwrap();
    let expected = e.account.automation_digest().unwrap();
    drop(e);
    for resimulate in [false, true] {
        let recovered = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(recovered.account.automation_digest().unwrap(), expected);
    }
}

#[test]
fn adjacent_replay_still_rejects_a_false_predecessor_without_publishing() {
    for resimulate in [false, true] {
        let (_dir, mut e) = super::super::tests::portfolio::ready();
        seed(&mut e, false);
        let mut predecessor = None;
        let mut encodings = crate::automation::DigestCache::default();
        for i in 0..2 {
            let (_, mut record) = e
                .account
                .plan_automation(Event {
                    sequence: e.account.automation.as_ref().unwrap().sequence + 1,
                    at_ms: 1_000_000,
                    input: Source::Clock,
                })
                .unwrap();
            if i == 0 {
                predecessor = Some(
                    e.account
                        .replay_automation(&record, resimulate, None, &mut encodings)
                        .unwrap(),
                );
            } else {
                let before = e.account.automation_digest().unwrap();
                record.before = [0; 32];
                assert!(e
                    .account
                    .replay_automation(&record, resimulate, predecessor.take(), &mut encodings)
                    .is_err());
                assert_eq!(e.account.automation_digest().unwrap(), before);
            }
        }
    }
}

#[test]
fn pending_takers_are_local_reservations_and_consumption_precedes_fixed_share_fok() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    let mut c = config();
    c.params.shrink_ppt = 0;
    seed_config(&mut e, true, c);
    let input = e.account.execution.orders()[&1].input.clone();
    e.account.prepared(input, [42; 32]).unwrap();
    let book = |at| Source::Book {
        market: 1,
        leg: Leg::Up,
        source_ms: at,
        bids: vec![(4000, 20_000_000)],
        asks: vec![(4300, 20_000_000)],
    };
    e.automation_event(1_000_100, book(1_000_100)).unwrap();
    let state = e.account.automation.as_ref().unwrap();
    let pending = state
        .decisions
        .steps
        .iter()
        .flat_map(|s| &s.operations)
        .find_map(|op| match op {
            crate::strategy_runtime::Op::Place { spec }
                if spec.kind == crate::strategy_runtime::Kind::WaitingTake =>
            {
                Some(spec.id)
            }
            _ => None,
        })
        .unwrap();
    assert!(e.account.execution.orders()[&pending].unsigned);
    let waiting_input = e.account.execution.orders()[&pending].input.clone();
    assert!(e
        .account
        .automation_sendable(&waiting_input, 1_000_500)
        .is_err());
    assert_eq!(
        e.account.execution.orders()[&1].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(408_192))
    );
    e.automation_event(1_000_400, book(1_000_400)).unwrap();
    assert_eq!(
        e.account.execution.orders()[&pending].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(0))
    );
    assert!(e.account.automation.as_ref().unwrap().decisions.steps.iter().flat_map(|s| &s.operations).any(|op|
        matches!(op,crate::strategy_runtime::Op::Place { spec } if spec.kind == crate::strategy_runtime::Kind::Fok)));
    // A source latency deadline does not release the original sent maker.
    assert_eq!(
        e.account.execution.orders()[&1].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(408_192))
    );
}

#[test]
fn v3_taker_policy_is_explicitly_held_without_relaxing_share_caps() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, false);
    // Alter only this disposable preview to exercise the adapter branch; no
    // journal or signature test claims this is a valid V3 identity migration.
    e.account.identity.protocol_version = 3;
    e.automation_event(1_000_000, Source::Resume).unwrap();
    let steps = &e.account.automation.as_ref().unwrap().decisions.steps;
    assert_eq!(
        steps
            .iter()
            .filter(|s| s.taker
                && s.reason == "budget_fok_requires_explicit_risk_profile"
                && s.operations.is_empty())
            .count(),
        2
    );
    assert_eq!(e.account.execution.orders().len(), 2);
    assert!(e
        .account
        .execution
        .orders()
        .values()
        .all(|o| o.input.post_only && o.intent.budget().is_none()));
}

#[test]
fn excluding_own_hold_before_clipping_cannot_restore_revoked_allowance() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    let id = e.account.primary.id;
    let mut tracking =
        serde_json::to_value(e.account.primary.authorizations.as_ref().unwrap()).unwrap();
    // Less allowance than even the other leg's hold: excluding this order must
    // not add its 408,192 back after the remaining allowance has clipped to zero.
    let mut allowance = [0u8; 32];
    allowance[24..].copy_from_slice(&100_000u64.to_be_bytes());
    tracking["completed"]["reading"]["buy_allowance"] = serde_json::json!(allowance);
    tracking["shared"]["reading"]["buy_allowance"] = serde_json::json!(allowance);
    e.account.primary.authorizations = Some(serde_json::from_value(tracking).unwrap());
    let input = e.account.execution.orders()[&1].input.clone();
    assert_eq!(
        e.account
            .authorization_budget_excluding(id, Some(1))
            .unwrap()
            .unwrap()
            .cash,
        0
    );
    assert!(e.account.reserve(&input).is_err());
    // An unfinished new authorization challenge already holds all admissions.
    let context = e.account.authorization_context_for(id).unwrap();
    e.record_authorizations_for(
        id,
        crate::authorizations::Event::Begin { at: 1002, context },
    )
    .unwrap();
    assert!(e.account.reserve(&input).is_err());
    assert_eq!(e.account.available().unwrap().0, 9_183_616);
}

#[test]
fn account_depth_grace_survives_recovery_but_book_gap_fences_immediately() {
    let (dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    let held = e.account.available().unwrap();
    let clock = Event {
        sequence: e.account.automation.as_ref().unwrap().sequence + 1,
        at_ms: 1_002_001,
        input: Source::Clock,
    };
    let (_, record) = e.account.plan_automation(clock.clone()).unwrap();
    assert_eq!(record.automation_version, 2);
    e.record_automation(clock).unwrap();
    assert_eq!(e.account.available().unwrap(), held);
    drop(e);

    let mut e = Engine::load_mode(&dir.0, true).unwrap();
    e.automation_event(1_005_000, Source::Clock).unwrap();
    assert_eq!(e.account.available().unwrap(), held);

    let event = Event {
        sequence: e.account.automation.as_ref().unwrap().sequence + 1,
        at_ms: 1_005_000,
        input: Source::BookGap { market: 1 },
    };
    let (next, record) = e.account.plan_automation(event).unwrap();
    assert_eq!(next.available().unwrap().0, 10_000_000);
    assert_eq!(record.automation_version, 1);
    e.account.apply_automation(&record, false).unwrap();
    assert_eq!(e.account.available().unwrap(), next.available().unwrap());
}

#[test]
fn account_dispatch_can_retry_maker_on_recovered_depth_during_spot_grace() {
    let (_dir, mut e) = super::super::tests::portfolio::ready();
    seed(&mut e, true);
    e.automation_event(1_002_501, Source::Clock).unwrap();
    let input = e.account.execution.orders()[&1].input.clone();
    assert!(e.account.automation_sendable(&input, 1_002_501).is_err());
    for leg in [Leg::Up, Leg::Down] {
        e.automation_event(
            1_002_502,
            Source::Book {
                market: 1,
                leg,
                source_ms: 1_002_502,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
        )
        .unwrap();
    }
    assert_eq!(
        e.account.automation.as_ref().unwrap().decisions.valuations[0].reason,
        "SigmaStale"
    );
    e.account.automation_sendable(&input, 1_002_502).unwrap();
}
