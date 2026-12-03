//! Fixed counterexamples for paper fill inflation and failure atomicity.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::disallowed_methods
)]
#![allow(clippy::disallowed_macros, reason = "Integration assertions")]
use pm_oms::{
    sim::{Error, Matcher, Model},
    OrderState, Submission, SubmissionError,
};
use pm_types::{
    BuyBudget, DepthBook, InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side,
    UnixSeconds,
};
fn book(at: u64, bids: &[(u32, i64)], asks: &[(u32, i64)]) -> DepthBook {
    let levels = |v: &[(u32, i64)]| {
        v.iter()
            .map(|(p, q)| (Price::new(*p), Qty::new(*q).unwrap()))
            .collect::<Vec<_>>()
    };
    let mut b = DepthBook::default();
    b.snapshot(at, &levels(bids), &levels(asks)).unwrap();
    b
}
fn order(id: u64, side: Side, p: u32, q: i64, kind: OrderType) -> Intent {
    Intent::new(
        IntentId::new(id).unwrap(),
        InstrumentId::new([1; 32]).unwrap(),
        side,
        Price::new(p),
        Qty::new(q).unwrap(),
        kind,
        UnixSeconds::new(if kind == OrderType::Gtd { 1000 } else { 0 }),
    )
    .unwrap()
}
#[test]
fn shared_submission_preserves_maker_intent_when_book_moves_before_arrival() {
    for side in [Side::Buy, Side::Sell] {
        let mut m = Matcher::new(Model::Conservative);
        m.observe(&book(1, &[(4000, 10_000_000)], &[(6000, 10_000_000)]))
            .unwrap();
        let intent = order(1, side, 4500, 5_000_000, OrderType::Gtd);
        let maker = Submission::new(intent, true).unwrap();
        let mut resting = m.clone();
        assert!(resting.submit_order_at(maker, 10).unwrap().is_empty());
        assert_eq!(resting.order(intent.id()).unwrap().state, OrderState::Live);
        let (bid, ask) = if side == Side::Buy {
            (3000, 4000)
        } else {
            (5000, 6000)
        };
        m.observe(&book(2, &[(bid, 10_000_000)], &[(ask, 10_000_000)]))
            .unwrap();
        let before = m.clone();
        assert_eq!(m.submit_order_at(maker, 50), Err(Error::PostOnly));
        assert_eq!(m, before);
        let fills = m
            .submit_order_at(Submission::new(intent, false).unwrap(), 50)
            .unwrap();
        assert_eq!(fills.len(), 1);
        assert_eq!(fills.first().unwrap().shares, 5_000_000);
        assert!(!fills.first().unwrap().maker);
        assert_eq!(m.order(intent.id()).unwrap().state, OrderState::Matched);
    }
}

#[test]
fn incompatible_post_only_orders_fail_before_any_matcher_mutation() {
    let mut m = Matcher::new(Model::Optimistic);
    m.observe(&book(1, &[], &[(4000, 10_000_000)])).unwrap();
    for side in [Side::Buy, Side::Sell] {
        for kind in [OrderType::Fak, OrderType::Fok] {
            let intent = order(1, side, 5000, 5_000_000, kind);
            let before = m.clone();
            assert_eq!(
                Submission::new(intent, true),
                Err(SubmissionError::PostOnlyRequiresRestingOrder)
            );
            assert_eq!(
                m.submit(intent, true),
                Err(Error::InvalidSubmission(
                    SubmissionError::PostOnlyRequiresRestingOrder
                ))
            );
            assert_eq!(m, before);
            assert!(Submission::new(intent, false).is_ok());
        }
    }
}
#[test]
fn fok_is_atomic_and_shadow_depth_never_refills_on_repeated_quotes() {
    let b = book(10, &[], &[(4000, 5_000_000), (4500, 5_000_000)]);
    let mut m = Matcher::new(Model::Conservative);
    m.observe(&b).unwrap();
    assert!(m
        .submit(order(1, Side::Buy, 4500, 11_000_000, OrderType::Fok), false)
        .unwrap()
        .is_empty());
    assert_eq!(
        m.order(IntentId::new(1).unwrap()).unwrap().state,
        OrderState::Canceled
    );
    let f = m
        .submit(order(2, Side::Buy, 4500, 10_000_000, OrderType::Fak), false)
        .unwrap();
    assert_eq!(f.iter().map(|f| f.cash).sum::<i64>(), 4_250_000);
    m.observe(&b).unwrap();
    let before = m.clone();
    assert_eq!(
        m.submit(order(3, Side::Buy, 4500, 10_000_000, OrderType::Gtd), true),
        Err(Error::PostOnly)
    );
    assert_eq!(m, before);
    assert!(m
        .submit(order(3, Side::Buy, 4500, 10_000_000, OrderType::Fak), false)
        .unwrap()
        .is_empty());
    m.observe(&book(11, &[], &[(4000, 7_000_000), (4500, 5_000_000)]))
        .unwrap();
    let f = m
        .submit(order(4, Side::Buy, 4500, 10_000_000, OrderType::Fak), false)
        .unwrap();
    assert_eq!(f.iter().map(|f| f.shares).sum::<i64>(), 2_000_000);
}
#[test]
fn buy_budget_spends_cash_and_does_not_stop_at_signed_minimum_shares() {
    let mut m = Matcher::new(Model::Optimistic);
    m.observe(&book(1, &[], &[(3500, 10_000_000)])).unwrap();
    let b = BuyBudget::new(Micros::new(2_200_000), Price::new(4000), Price::new(100)).unwrap();
    let i = Intent::buy_budget(
        IntentId::new(1).unwrap(),
        InstrumentId::new([1; 32]).unwrap(),
        b,
        OrderType::Fok,
    )
    .unwrap();
    let f = m.submit(i, false).unwrap();
    assert_eq!(f.iter().map(|f| f.cash).sum::<i64>(), 2_200_000);
    assert_eq!(f.iter().map(|f| f.shares).sum::<i64>(), 6_285_714);
    assert_eq!(m.order(i.id()).unwrap().state, OrderState::Matched);
}

#[test]
fn share_limit_gtc_fills_at_most_its_size_and_rests_any_unfilled_shares() {
    let mut m = Matcher::new(Model::Conservative);
    m.observe(&book(1, &[], &[(3500, 6_000_000)])).unwrap();
    let full = order(1, Side::Buy, 4000, 5_000_000, OrderType::Gtc);
    let fills = m.submit(full, false).unwrap();
    assert_eq!(fills.iter().map(|f| f.shares).sum::<i64>(), 5_000_000);
    assert_eq!(fills.iter().map(|f| f.cash).sum::<i64>(), 1_750_000);
    assert_eq!(m.order(full.id()).unwrap().state, OrderState::Matched);

    let partial = order(2, Side::Buy, 4000, 5_000_000, OrderType::Gtc);
    let fills = m.submit(partial, false).unwrap();
    assert_eq!(fills.iter().map(|f| f.shares).sum::<i64>(), 1_000_000);
    assert_eq!(
        m.order(partial.id()).unwrap().state,
        OrderState::PartiallyFilled
    );
    let fills = m.trade(Side::Sell, Price::new(4000), 5_000_000).unwrap();
    assert_eq!(fills.iter().map(|f| f.shares).sum::<i64>(), 4_000_000);
    assert_eq!(m.order(partial.id()).unwrap().state, OrderState::Matched);
}
#[test]
fn external_arrivals_join_behind_existing_order_and_a_print_is_shared() {
    for model in [Model::Conservative, Model::Optimistic] {
        let mut m = Matcher::new(model);
        m.observe(&book(1, &[(4000, 3_000_000)], &[])).unwrap();
        m.submit(order(1, Side::Buy, 4000, 2_000_000, OrderType::Gtd), true)
            .unwrap();
        m.observe(&book(2, &[(4000, 5_000_000)], &[])).unwrap();
        m.submit(order(2, Side::Buy, 4000, 1_000_000, OrderType::Gtd), true)
            .unwrap();
        if model == Model::Conservative {
            let f = m.trade(Side::Sell, Price::new(4000), 6_000_000).unwrap();
            assert_eq!(f.len(), 1);
            assert_eq!(f.first().unwrap().shares, 2_000_000);
            assert_eq!(
                m.order(IntentId::new(2).unwrap()).unwrap().matched_shares,
                0
            );
            let f = m.trade(Side::Sell, Price::new(4000), 2_000_000).unwrap();
            assert_eq!(f.first().unwrap().shares, 1_000_000);
        } else {
            let f = m.trade(Side::Sell, Price::new(4000), 2_500_000).unwrap();
            assert_eq!(f.iter().map(|f| f.shares).sum::<i64>(), 2_500_000);
            assert_eq!(
                m.order(IntentId::new(2).unwrap()).unwrap().matched_shares,
                500_000
            );
        }
    }
}
#[test]
fn unknown_depth_cancellations_do_not_advance_conservative_queue() {
    let mut m = Matcher::new(Model::Conservative);
    m.observe(&book(1, &[(4000, 3_000_000)], &[])).unwrap();
    let i = order(1, Side::Buy, 4000, 2_000_000, OrderType::Gtd);
    m.submit(i, true).unwrap();
    m.observe(&book(2, &[], &[])).unwrap();
    assert!(m
        .trade(Side::Sell, Price::new(4000), 3_000_000)
        .unwrap()
        .is_empty());
    let before = m.state_bytes().unwrap();
    assert_eq!(
        m.trade(Side::Sell, Price::new(4000), 500_000)
            .unwrap()
            .first()
            .unwrap()
            .shares,
        500_000
    );
    assert_ne!(before, m.state_bytes().unwrap());
    m.cancel(i.id()).unwrap();
    assert!(m
        .trade(Side::Sell, Price::new(4000), 5_000_000)
        .unwrap()
        .is_empty());
}
#[test]
fn maker_price_priority_self_cross_and_gap_do_not_revive_orders() {
    let mut m = Matcher::new(Model::Optimistic);
    m.observe(&book(1, &[], &[])).unwrap();
    let low = order(1, Side::Buy, 4000, 1_000_000, OrderType::Gtd);
    let high = order(2, Side::Buy, 4100, 1_000_000, OrderType::Gtd);
    m.submit(low, true).unwrap();
    m.submit(high, true).unwrap();
    let before = m.clone();
    assert_eq!(
        m.submit(order(3, Side::Sell, 4100, 1_000_000, OrderType::Gtd), false),
        Err(Error::SelfCross)
    );
    assert_eq!(m, before);
    let f = m.trade(Side::Sell, Price::new(3900), 1_500_000).unwrap();
    assert_eq!(f.first().unwrap().id, high.id());
    assert_eq!(f.last().unwrap().shares, 500_000);
    m.gap();
    assert!(!m.ready());
    m.observe(&book(2, &[], &[])).unwrap();
    assert!(m
        .trade(Side::Sell, Price::new(4000), 5_000_000)
        .unwrap()
        .is_empty());
    assert_eq!(m.submit(low, true), Err(Error::Duplicate));
}
#[test]
fn invalid_inputs_and_capacity_fail_without_mutating_existing_state() {
    let mut m = Matcher::new(Model::Optimistic);
    m.observe(&book(1, &[], &[])).unwrap();
    for id in 1..=512 {
        m.submit(order(id, Side::Buy, 4000, 10_000, OrderType::Gtd), true)
            .unwrap();
    }
    let before = m.clone();
    assert_eq!(
        m.submit(order(513, Side::Buy, 4000, 10_000, OrderType::Gtd), true),
        Err(Error::Capacity)
    );
    for (p, q) in [(0, 1), (10000, 1), (4000, 0), (4000, -1)] {
        assert!(m.trade(Side::Sell, Price::new(p), q).is_err());
        assert_eq!(m, before);
    }
}
#[test]
fn delayed_prints_cannot_fill_orders_created_after_the_print() {
    let mut m = Matcher::new(Model::Optimistic);
    m.observe(&book(1, &[], &[])).unwrap();
    let i = order(1, Side::Buy, 4000, 1_000_000, OrderType::Gtd);
    m.submit_at(i, true, 100).unwrap();
    assert!(m
        .trade_at(Side::Sell, Price::new(4000), 1_000_000, 99)
        .unwrap()
        .is_empty());
    assert_eq!(
        m.trade_at(Side::Sell, Price::new(4000), 1_000_000, 100)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn retiring_over_a_thousand_orders_preserves_queue_and_consumed_depth() {
    for model in [Model::Conservative, Model::Optimistic] {
        let mut m = Matcher::new(model);
        m.observe(&book(1, &[(4000, 3_000_000)], &[(6000, 2_000_000)]))
            .unwrap();
        m.submit(order(1, Side::Buy, 4000, 2_000_000, OrderType::Gtd), true)
            .unwrap();
        // External arrivals join behind order 1. The ask is already consumed.
        m.observe(&book(2, &[(4000, 5_000_000)], &[(6000, 2_000_000)]))
            .unwrap();
        let fills = m
            .submit(order(2, Side::Buy, 6000, 2_000_000, OrderType::Fok), false)
            .unwrap();
        assert_eq!(fills.iter().map(|f| f.cash).sum::<i64>(), 1_200_000);
        let mut unchanged = m.clone();
        for id in 3..=1100 {
            m.submit(order(id, Side::Buy, 3900, 10_000, OrderType::Gtd), true)
                .unwrap();
            m.cancel(IntentId::new(id).unwrap()).unwrap();
            if id % 200 == 0 {
                assert!(m.retire_terminal_through(id).unwrap() > 0);
                assert_eq!(m.orders().count(), 1);
            }
        }
        m.retire_terminal_through(1100).unwrap();
        for quantity in [1_000_000, 3_500_000, 2_000_000] {
            assert_eq!(
                m.trade(Side::Sell, Price::new(4000), quantity).unwrap(),
                unchanged
                    .trade(Side::Sell, Price::new(4000), quantity)
                    .unwrap()
            );
        }
        let last = order(1101, Side::Buy, 6000, 1_000_000, OrderType::Fok);
        assert!(m.submit(last, false).unwrap().is_empty());
        assert_eq!(m.order(last.id()), {
            assert!(unchanged.submit(last, false).unwrap().is_empty());
            unchanged.order(last.id())
        });
        assert!(m.retire_terminal_through(1101).unwrap() >= 1);
        let before = m.clone();
        assert_eq!(
            m.submit(order(1, Side::Buy, 4000, 10_000, OrderType::Gtd), true),
            Err(Error::Duplicate)
        );
        assert_eq!(m.submit(last, false), Err(Error::Duplicate));
        assert!(m.retire_terminal_through(1000).is_err());
        assert_eq!(m, before);
    }
}

#[test]
fn retirement_cannot_free_live_capacity_or_reuse_skipped_ids_after_gap() {
    let mut m = Matcher::new(Model::Optimistic);
    m.observe(&book(1, &[], &[])).unwrap();
    for id in 1..=512 {
        m.submit(order(id, Side::Buy, 4000, 10_000, OrderType::Gtd), true)
            .unwrap();
    }
    assert_eq!(m.retire_terminal_through(1000).unwrap(), 0);
    let before = m.clone();
    assert_eq!(
        m.submit(order(513, Side::Buy, 4000, 10_000, OrderType::Gtd), true),
        Err(Error::Duplicate)
    );
    assert_eq!(
        m.submit(order(1001, Side::Buy, 4000, 10_000, OrderType::Gtd), true),
        Err(Error::Capacity)
    );
    assert_eq!(m, before);
    // A previously active ID below the cutoff may finish and retire later.
    m.cancel(IntentId::new(1).unwrap()).unwrap();
    assert_eq!(m.retire_terminal_through(1000).unwrap(), 1);
    m.submit(order(1001, Side::Buy, 4000, 10_000, OrderType::Gtd), true)
        .unwrap();
    m.gap();
    assert_eq!(m.retire_terminal_through(1001).unwrap(), 512);
    m.observe(&book(2, &[], &[])).unwrap();
    assert_eq!(
        m.submit(order(900, Side::Buy, 4000, 10_000, OrderType::Gtd), true),
        Err(Error::Duplicate)
    );
    m.submit(order(1002, Side::Buy, 4000, 10_000, OrderType::Gtd), true)
        .unwrap();
}
