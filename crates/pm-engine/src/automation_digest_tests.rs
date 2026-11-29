//! Mutated same-ID inputs, failed previews and bounded cache fallback.
//! The original full digest stays the oracle for every cached computation.
use super::*;
use crate::automation::DigestCache;
use crate::model::{BuyBudgetInput, Input as OrderInput};

#[test]
fn summary_encodings_follow_holds_identity_and_discovery_and_fall_back() {
    let (_dir, mut e) = crate::engine::tests::portfolio::ready();
    seed(&mut e, true);
    let original = e.account.automation_snapshot().unwrap();
    let mut cache = crate::model::SummaryOrderCache::default();
    let before = cache.summary(&e.account).unwrap();
    assert_eq!(cache.size().0, 2);
    let mutations: &[fn(&mut crate::model::Order)] = &[
        |o| o.hash = [42; 32],
        |o| o.discovery.cursor = Some("next\"\\\n雪".into()),
        |o| o.discovery.error = Some("trade-page-unavailable".into()),
        |o| o.cancel_confirmed().unwrap(),
    ];
    for change in mutations {
        e.account = original.automation_snapshot().unwrap();
        change(e.account.execution.order_mut(&1).unwrap());
        let summary = cache.summary(&e.account).unwrap();
        assert_eq!(summary, e.account.summary(false).unwrap());
        assert_ne!(summary, before);
    }
    e.account = original.automation_snapshot().unwrap();
    e.account.execution.order_mut(&1).unwrap().discovery.cursor = Some("x".repeat(8192));
    assert_eq!(
        cache.summary(&e.account).unwrap(),
        e.account.summary(false).unwrap()
    );
    assert_eq!(cache.size(), (0, 0));
    e.account = original.automation_snapshot().unwrap();
    assert_eq!(cache.summary(&e.account).unwrap(), before);
    e.automation_event(1_000_001, Source::Pause).unwrap();
    e.account.execution.archive_terminal(1).unwrap();
    assert_eq!(
        cache.summary(&e.account).unwrap(),
        e.account.summary(false).unwrap()
    );
    assert_eq!(cache.size().0, 1);
}

#[test]
fn same_order_id_never_hides_a_changed_input_field() {
    let (_dir, mut e) = crate::engine::tests::portfolio::ready();
    seed(&mut e, true);
    let original = e.account.execution.orders()[&1].input.clone();
    let mut cache = DigestCache::default();
    let before = cache.digest(&e.account).unwrap();
    let mutations: &[fn(&mut OrderInput)] = &[
        |v| v.id = 99,
        |v| v.token = "quoted\"\\\n雪".into(),
        |v| v.side = "SELL".into(),
        |v| v.price = "0.41".into(),
        |v| v.size = "2".into(),
        |v| {
            v.buy_budget = Some(BuyBudgetInput {
                version: 1,
                cash: "0.4".into(),
                tick: "0.01".into(),
            })
        },
        |v| v.order_type = "FOK".into(),
        |v| v.post_only = false,
        |v| v.expiration = 1400,
        |v| v.salt = 999,
        |v| v.timestamp_ms = 1_000_001,
        |v| v.cash_fee_cap = 100,
        |v| v.share_fee_cap = 100,
    ];
    // Deliberate representation mutations test cache transparency, not order
    // acceptance: no validation, reservation or placement is invoked here.
    for change in mutations {
        let mut input = original.clone();
        change(&mut input);
        assert_ne!(input, original);
        e.account.execution.order_mut(&1).unwrap().input = input;
        let digest = cache.digest(&e.account).unwrap();
        assert_eq!(digest, e.account.automation_digest().unwrap());
        assert_ne!(digest, before);
    }
    e.account.execution.order_mut(&1).unwrap().input = original;
    assert_eq!(cache.digest(&e.account).unwrap(), before);
    e.account.execution.order_mut(&1).unwrap().unsigned = false;
    assert_ne!(cache.digest(&e.account).unwrap(), before);
}

#[test]
fn oversize_fallback_and_retirement_do_not_retain_unbounded_encodings() {
    let (_dir, mut e) = crate::engine::tests::portfolio::ready();
    seed(&mut e, true);
    let mut cache = DigestCache::default();
    let before = cache.digest(&e.account).unwrap();
    assert_eq!(cache.size().0, 2);
    let original = e.account.execution.orders()[&1].input.token.clone();
    e.account.execution.order_mut(&1).unwrap().input.token = "0".repeat(8192);
    assert_eq!(
        cache.digest(&e.account).unwrap(),
        e.account.automation_digest().unwrap()
    );
    assert_eq!(cache.size(), (0, 0));
    e.account.execution.order_mut(&1).unwrap().input.token = original;
    assert_eq!(cache.digest(&e.account).unwrap(), before);
    e.automation_event(1_000_001, Source::Pause).unwrap();
    e.account.execution.archive_terminal(1).unwrap();
    assert_eq!(
        cache.digest(&e.account).unwrap(),
        e.account.automation_digest().unwrap()
    );
    assert_eq!(cache.size().0, 1);
}

#[test]
fn encodings_from_a_rejected_preview_cannot_publish_or_change_a_retry() {
    for resimulate in [false, true] {
        let (_dir, mut e) = crate::engine::tests::portfolio::ready();
        seed(&mut e, false);
        let before = e.account.automation_digest().unwrap();
        let (_, record) = e
            .account
            .plan_automation(Event {
                sequence: e.account.automation.as_ref().unwrap().sequence + 1,
                at_ms: 1_000_000,
                input: Source::Resume,
            })
            .unwrap();
        let mut cache = DigestCache::default();
        let mut damaged = record.clone();
        damaged.after = [0; 32];
        assert!(e
            .account
            .replay_automation(&damaged, resimulate, None, &mut cache)
            .is_err());
        assert_eq!(e.account.automation_digest().unwrap(), before);
        e.account
            .replay_automation(&record, resimulate, None, &mut cache)
            .unwrap();
        assert_eq!(e.account.automation_digest().unwrap(), record.after);
    }
}
