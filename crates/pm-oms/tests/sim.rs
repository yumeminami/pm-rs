//! Fixed counterexamples for paper fill inflation and failure atomicity.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::disallowed_methods
)]
#![allow(clippy::disallowed_macros, reason = "Integration assertions")]
use pm_oms::{
    sim::{Error, Matcher, Model},
    OrderState,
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
