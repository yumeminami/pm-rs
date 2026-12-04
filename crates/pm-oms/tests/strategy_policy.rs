//! Independent risk/conservation and causal invariants, not Python-to-Rust copies.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
#![allow(clippy::disallowed_macros, reason = "Integration assertions")]
use pm_oms::strategy::*;
const NOW: u64 = 100_000;
fn limits() -> Limits {
    Limits {
        market_net_micros: 20_000_000,
        market_cost_micros: 100_000_000,
        total_net_micros: 40_000_000,
        total_cost_micros: 200_000_000,
    }
}
fn position(market: u64) -> Position {
    Position {
        market,
        up_micros: 0,
        down_micros: 0,
        cost_micros: 0,
    }
}
fn hold(id: u64, outcome: Outcome, qty: i64, unit: i64) -> Reservation {
    Reservation {
        id,
        market: 1,
        outcome,
        remaining_micros: qty,
        unit_cost_ppt: unit,
        cancel_ready_ms: None,
    }
}
fn context(outcome: Outcome) -> Context {
    Context {
        market: 1,
        outcome,
        now_ms: NOW,
        fair_value_ppt: Some(500_000_000_000),
        fair_value_at_ms: NOW,
    }
}
fn book() -> Book {
    Book {
        bid_pips: Some(4000),
        ask_pips: Some(4500),
        bid_size_micros: Some(10_000_000),
        ask_size_micros: Some(10_000_000),
        depth_at_ms: Some(NOW),
    }
}
fn maker_params() -> MakerParams {
    MakerParams {
        delta_ppt: 10_000_000_000,
        min_edge_ppt: 0,
        base_qty_micros: 5_000_000,
        limits: limits(),
    }
}
fn taker_params() -> TakerParams {
    TakerParams {
        fee_rate_ppt: 50_000_000_000,
        min_edge_ppt: 20_000_000_000,
        base_qty_micros: 5_000_000,
        limits: limits(),
    }
}
#[test]
fn both_outcomes_reserve_capacity_and_cancels_release_only_when_effective() {
    let positions = [position(1)];
    let mut reservations = [
        hold(1, Outcome::Up, 20_000_000, 400_000_000_000),
        hold(2, Outcome::Down, 20_000_000, 400_000_000_000),
    ];
    reservations.first_mut().unwrap().cancel_ready_ms = Some(NOW + 1);
    let p = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: 0,
    };
    assert_eq!(
        room(
            p,
            1,
            Outcome::Up,
            NOW,
            400_000_000_000,
            5_000_000,
            limits(),
            None
        )
        .unwrap(),
        0
    );
    assert_eq!(
        room(
            p,
            1,
            Outcome::Up,
            NOW + 1,
            400_000_000_000,
            5_000_000,
            limits(),
            None
        )
        .unwrap(),
        5_000_000
    );
}
#[test]
fn realized_gains_do_not_expand_cash_and_orphan_costs_and_losses_count() {
    let mut orphan = position(2);
    orphan.up_micros = 400_000_000;
    orphan.down_micros = 400_000_000;
    orphan.cost_micros = 199_000_000;
    let positions = [position(1), orphan];
    let mut p = Portfolio {
        positions: &positions,
        reservations: &[],
        realized_micros: 50_000_000,
    };
    assert_eq!(
        room(
            p,
            1,
            Outcome::Up,
            NOW,
            500_000_000_000,
            5_000_000,
            limits(),
            None
        )
        .unwrap(),
        2_000_000
    );
    p.realized_micros = -2_000_000;
    assert_eq!(
        room(
            p,
            1,
            Outcome::Up,
            NOW,
            500_000_000_000,
            5_000_000,
            limits(),
            None
        )
        .unwrap(),
        0
    );
}
#[test]
fn fractional_reservation_cost_does_not_create_capacity() {
    let positions = [position(1)];
    let reservations = [hold(1, Outcome::Down, 3, 600_000_000_000)];
    let p = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: 0,
    };
    let mut limit = limits();
    limit.market_cost_micros = 2;
    // 2 micro cash less 1.8 micro held leaves only half a share micro at 0.4.
    assert_eq!(
        room(
            p,
            1,
            Outcome::Up,
            NOW,
            400_000_000_000,
            5_000_000,
            limit,
            None
        )
        .unwrap(),
        0
    );
    limit.market_cost_micros = 3;
    let qty = room(
        p,
        1,
        Outcome::Up,
        NOW,
        400_000_000_000,
        5_000_000,
        limit,
        None,
    )
    .unwrap();
    assert_eq!(qty, 3);
    assert!(i128::from(qty) * 400_000_000_000 + 3 * 600_000_000_000 <= 3 * SCALE);
}
#[test]
fn duplicate_or_wrong_market_reservation_cannot_be_excluded() {
    let positions = [position(1), position(2)];
    let reservations = [hold(1, Outcome::Up, 1, 400_000_000_000); 2];
    let p = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: 0,
    };
    assert_eq!(
        room(p, 1, Outcome::Up, NOW, 400_000_000_000, 1, limits(), None),
        Err(Error::PortfolioIdentity)
    );
    let reservations = [hold(1, Outcome::Up, 1, 400_000_000_000)];
    let p = Portfolio {
        reservations: &reservations,
        ..p
    };
    assert_eq!(
        room(
            p,
            2,
            Outcome::Up,
            NOW,
            400_000_000_000,
            1,
            limits(),
            Some(1)
        ),
        Err(Error::PortfolioIdentity)
    );
}
#[test]
fn same_price_preserves_identity_unless_the_hold_exceeds_available_room() {
    let mut local = position(1);
    let reservations = [hold(1, Outcome::Up, 5_000_000, 400_000_000_000)];
    let run = |local| {
        maker(
            context(Outcome::Up),
            Portfolio {
                positions: &[local],
                reservations: &reservations,
                realized_micros: 0,
            },
            book(),
            maker_params(),
            Some(1),
            NOW + 1000,
        )
        .unwrap()
    };
    let kept = run(local);
    assert_eq!(kept.keep, Some(1));
    assert!(kept.cancel.is_none() && kept.place.is_none());
    local.up_micros = 16_000_000;
    local.cost_micros = 6_000_000;
    let canceled = run(local);
    assert_eq!(canceled.reason, Reason::RiskLimit);
    assert_eq!(
        canceled.cancel,
        Some(Cancel {
            id: 1,
            ready_ms: NOW + 250
        })
    );
    assert!(canceled.keep.is_none() && canceled.place.is_none());
}
#[test]
fn sequential_up_then_down_cannot_each_spend_the_same_capacity() {
    let positions = [position(1)];
    let mut params = maker_params();
    params.limits.total_net_micros = 7_000_000;
    let p = Portfolio {
        positions: &positions,
        reservations: &[],
        realized_micros: 0,
    };
    let up = maker(context(Outcome::Up), p, book(), params, None, NOW + 1000)
        .unwrap()
        .place
        .unwrap();
    assert_eq!(up.qty_micros, 5_000_000);
    let reservations = [hold(
        1,
        Outcome::Up,
        up.qty_micros,
        i64::from(up.price_pips) * 100_000_000,
    )];
    let down = maker(
        context(Outcome::Down),
        Portfolio {
            reservations: &reservations,
            ..p
        },
        book(),
        params,
        None,
        NOW + 1000,
    )
    .unwrap()
    .place
    .unwrap();
    assert_eq!(down.qty_micros, 2_000_000);
    assert_eq!(
        up.qty_micros + down.qty_micros,
        params.limits.total_net_micros
    );
}
#[test]
fn replacement_keeps_old_hold_and_does_not_reuse_its_queue() {
    let positions = [position(1)];
    let reservations = [hold(1, Outcome::Up, 3_000_000, 450_000_000_000)];
    let mut params = maker_params();
    params.limits.total_net_micros = 5_000_000;
    let d = maker(
        context(Outcome::Up),
        Portfolio {
            positions: &positions,
            reservations: &reservations,
            realized_micros: 0,
        },
        book(),
        params,
        Some(1),
        NOW + 1000,
    )
    .unwrap();
    assert_eq!(
        d.cancel,
        Some(Cancel {
            id: 1,
            ready_ms: NOW + 250
        })
    );
    assert_eq!(d.place.unwrap().qty_micros, 2_000_000);
    assert_eq!(d.place.unwrap().queue_micros, 10_000_000);
    assert!(d.keep.is_none());
}
#[test]
fn mature_taker_consumes_its_hold_but_requires_causal_fresh_depth_and_never_fills() {
    let positions = [position(1)];
    let reservations = [hold(2, Outcome::Up, 5_000_000, 462_375_000_000)];
    let p = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: 0,
    };
    let pending = PendingTake {
        reservation_id: 2,
        limit_pips: 4500,
        ready_ms: NOW,
    };
    let evaluate =
        |ctx, b, pending| taker(ctx, p, b, taker_params(), None, Some(pending), false).unwrap();
    let d = evaluate(context(Outcome::Up), book(), pending);
    assert_eq!(d.consume_pending, Some(2));
    assert_eq!(
        d.proposal,
        Some(TakeProposal::Fok {
            limit_pips: 4500,
            ask_pips: 4500,
            qty_micros: 5_000_000,
            unit_cost_ppt: 462_375_000_000
        })
    );
    for at in [NOW - 1, NOW + 1] {
        let d = evaluate(
            context(Outcome::Up),
            Book {
                depth_at_ms: Some(at),
                ..book()
            },
            pending,
        );
        assert_eq!(d.reason, Reason::FokFailed);
        assert!(d.proposal.is_none());
    }
    let wait = evaluate(
        context(Outcome::Up),
        book(),
        PendingTake {
            ready_ms: NOW + 1,
            ..pending
        },
    );
    assert_eq!(wait.reason, Reason::LatencyWait);
    assert!(wait.consume_pending.is_none() && wait.proposal.is_none());
    let invalid = evaluate(
        Context {
            fair_value_at_ms: NOW + 1,
            ..context(Outcome::Up)
        },
        book(),
        pending,
    );
    assert_eq!(invalid.reason, Reason::InvalidFv);
    assert_eq!(invalid.consume_pending, Some(2));
    assert!(invalid.proposal.is_none());
    assert_eq!(reservations.first().unwrap().remaining_micros, 5_000_000);
    assert_eq!(positions.first().unwrap().up_micros, 0);
}

#[test]
fn maker_keeps_queue_through_missing_or_stale_depth_until_grace_expires() {
    let positions = [position(1)];
    let reservations = [hold(1, Outcome::Up, 5_000_000, 400_000_000_000)];
    let portfolio = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: 0,
    };
    for (depth, reason) in [
        (Book::default(), Reason::MissingBook),
        (book(), Reason::StaleDepth),
    ] {
        let run = |age| {
            maker(
                Context {
                    now_ms: NOW + age,
                    ..context(Outcome::Up)
                },
                portfolio,
                depth,
                maker_params(),
                Some(1),
                NOW + 20_000,
            )
            .unwrap()
        };
        let held = run(QUOTE_GRACE_MS);
        assert_eq!(held.reason, reason);
        assert_eq!(held.keep, Some(1));
        assert!(held.cancel.is_none() && held.place.is_none());
        let expired = run(QUOTE_GRACE_MS + 1);
        assert_eq!(expired.cancel.unwrap().id, 1);
        assert!(expired.keep.is_none() && expired.place.is_none());
    }
}

#[test]
fn maker_keeps_full_net_limit_hold_with_missing_stale_or_fresh_depth() {
    let positions = [position(1)];
    let reservations = [hold(1, Outcome::Up, 5_000_000, 400_000_000_000)];
    let portfolio = Portfolio {
        positions: &positions,
        reservations: &reservations,
        realized_micros: 0,
    };
    let mut params = maker_params();
    params.limits.market_net_micros = 5_000_000;
    params.limits.total_net_micros = 5_000_000;
    for (depth, age, reason) in [
        (Book::default(), QUOTE_GRACE_MS, Reason::MissingBook),
        (book(), QUOTE_GRACE_MS, Reason::StaleDepth),
        (book(), 0, Reason::Quoted),
    ] {
        let decision = maker(
            Context {
                now_ms: NOW + age,
                ..context(Outcome::Up)
            },
            portfolio,
            depth,
            params,
            Some(1),
            NOW + 20_000,
        )
        .unwrap();
        assert_eq!(decision.keep, Some(1), "{reason:?}");
        assert_eq!(decision.reason, reason);
        assert!(decision.cancel.is_none() && decision.place.is_none());
    }
}

#[test]
fn maker_rests_off_bid_when_old_price_still_meets_edge_and_intent() {
    let positions = [position(1)];
    let reservations = [hold(1, Outcome::Up, 5_000_000, 390_000_000_000)];
    let mut params = maker_params();
    params.min_edge_ppt = 105_000_000_000;
    let d = maker(
        context(Outcome::Up),
        Portfolio {
            positions: &positions,
            reservations: &reservations,
            realized_micros: 0,
        },
        book(),
        params,
        Some(1),
        NOW + 1000,
    )
    .unwrap();
    assert_eq!(d.keep, Some(1));
    assert!(d.cancel.is_none() && d.place.is_none());
}
