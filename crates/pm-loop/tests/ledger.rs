//! Job: Exercise the order and execution tables and independently account for commitments.
//! Why: A failed fill or late cancellation can otherwise strand or double-spend cash.
//! Guarantees: Generated histories check every event, including rejected transitions.
//! Failure: Report the first differing state or balance.
//! Rejected: Inferring expected reservations from the implementation's snapshot.
//! Design: DESIGN.md section 14.4 and review rule R9.

use pm_ledger::ExecutionKey;
use pm_loop::{error::LoopError, latest::MonoNs, ledger::*};
use pm_types::{InstrumentId, IntentId, Micros, Price, Qty, RunId, Side};
type Check = Result<(), String>;
macro_rules! ok {
    ($e:expr) => {
        $e.map_err(|err| format!("{}: {err:?}", stringify!($e)))?
    };
}
macro_rules! check {
    ($e:expr) => {
        if !($e) {
            return Err(format!("line {}: {}", line!(), stringify!($e)));
        }
    };
}
fn ledger() -> Result<DualLedger, String> {
    Ok(ok!(DualLedger::new(
        LedgerConfig {
            zombie: ok!(ZombiePolicy::new(1500, 80)),
            cash_budget: Micros::new(100)
        },
        Epoch(1)
    )))
}
fn row(id: u8, side: Side) -> Result<RestOrder, String> {
    Ok(RestOrder {
        order: OrderRef { hash: [id; 32] },
        instrument: ok!(InstrumentId::new(
            [(id % 3).checked_add(1).ok_or("instrument")?; 32]
        )),
        side,
        price: Price::new(5000),
        original: ok!(Qty::new(100)),
        size_matched_micros: 0,
        status: RestOrderStatus::Live,
    })
}
fn prepare(r: RestOrder) -> Result<LedgerEvent, String> {
    Ok(LedgerEvent::Prepared {
        order: r.order,
        run: ok!(RunId::new(1)),
        instrument: r.instrument,
        side: r.side,
        price: r.price,
        qty: r.original,
    })
}
fn send(l: &mut DualLedger, event: LedgerEvent) -> pm_loop::error::Result<Applied> {
    l.apply(SequencedEvent {
        seq: l
            .snapshot()?
            .applied_seq
            .checked_add(1)
            .ok_or(LoopError::Overflow)?,
        event,
    })
}
fn trade(r: RestOrder, id: u8, status: FillStatus) -> Result<RestTrade, String> {
    Ok(RestTrade {
        order: r.order,
        key: ok!(ExecutionKey::new(
            ok!(IntentId::new(u64::from(id))),
            b"execution"
        )),
        instrument: r.instrument,
        side: r.side,
        price: r.price,
        qty: ok!(Qty::new(20)),
        fee_micros: 2,
        liquidity: Liquidity::Maker,
        status,
    })
}
fn event(t: RestTrade) -> LedgerEvent {
    LedgerEvent::Fill {
        order: t.order,
        key: t.key,
        instrument: t.instrument,
        side: t.side,
        price: t.price,
        qty: t.qty,
        fee_micros: t.fee_micros,
        liquidity: t.liquidity,
        status: t.status,
    }
}
fn rest() -> RestView {
    RestView {
        listed: vec![],
        looked_up: vec![],
        trades: vec![],
    }
}
#[test]
fn prepared_reserves_both_views_and_provenance() -> Check {
    let mut l = ledger()?;
    for id in 1..=15 {
        let r = row(id, Side::Buy)?;
        ok!(send(&mut l, prepare(r)?));
        let s = ok!(l.snapshot());
        check!(
            s.orders.get(&r.order).map(|o| o.origin)
                == Some(OrderOrigin::JournalProven {
                    run: ok!(RunId::new(1)),
                    prepared_seq: u64::from(id)
                })
        );
    }
    let s = ok!(l.snapshot());
    check!(s.cash.reserved.micros() == 750 && s.orders.len() == 15);
    for r in s.orders.values() {
        for view in [ExposureView::Quote, ExposureView::Risk] {
            check!(ok!(l.exposure(r.instrument, view, MonoNs(0))).worst_long_micros == 500);
            check!(ok!(l.cash_headroom(view, MonoNs(0))).micros() == -650);
        }
    }
    Ok(())
}
#[test]
fn accepted_keeps_hold_and_ordinals_are_atomic() -> Check {
    let mut l = ledger()?;
    let r = row(1, Side::Buy)?;
    let order = r.order;
    ok!(send(&mut l, prepare(r)?));
    ok!(send(&mut l, LedgerEvent::Accepted { order }));
    let before = l.clone();
    check!(ok!(l.snapshot()).cash.reserved.micros() == 50);
    for seq in [0, 2, 4, 3] {
        let response = l.apply(SequencedEvent {
            seq,
            event: prepare(r)?,
        });
        check!(if seq <= 2 {
            response == Ok(Applied::Duplicate)
        } else {
            matches!(response, Err(LoopError::Invalid(_)))
        });
        check!(l == before);
    }
    Ok(())
}
#[test]
fn rejected_and_proven_unsent_release() -> Check {
    let r = row(1, Side::Buy)?;
    let order = r.order;
    for close in [
        LedgerEvent::Rejected { order },
        LedgerEvent::ProvenUnsent { order },
    ] {
        let mut l = ledger()?;
        ok!(send(&mut l, prepare(r)?));
        ok!(send(&mut l, close));
        let s = ok!(l.snapshot());
        check!(s.orders.is_empty() && s.cash.reserved.micros() == 0);
        check!(matches!(
            send(&mut l, prepare(r)?),
            Err(LoopError::Invalid(_))
        ));
    }
    Ok(())
}
#[test]
fn fill_before_ack_is_allowed() -> Check {
    let mut l = ledger()?;
    let r = row(1, Side::Buy)?;
    ok!(send(&mut l, prepare(r)?));
    let t = trade(r, 1, FillStatus::Booked)?;
    ok!(send(&mut l, event(t)));
    let s = ok!(l.snapshot());
    let entry = s.orders.get(&r.order).ok_or("absent")?;
    check!(
        entry.phase == OrderPhase::Accepted
            && entry.remaining.micros() == 80
            && entry.matched_micros == 20
    );
    let last = RestTrade {
        qty: ok!(Qty::new(80)),
        ..trade(r, 2, FillStatus::Final)?
    };
    ok!(send(&mut l, event(last)));
    let s = ok!(l.snapshot());
    check!(s.orders.is_empty() && s.cash.reserved.micros() == 0 && s.cash.settled.micros() == -42);
    for bad in [
        RestTrade {
            qty: ok!(Qty::new(18)),
            ..t
        },
        RestTrade {
            price: Price::new(4000),
            ..t
        },
        trade(r, 3, FillStatus::Booked)?,
    ] {
        let before = l.clone();
        check!(matches!(send(&mut l, event(bad)), Err(LoopError::Invalid(_))) && before == l);
    }
    Ok(())
}
#[test]
fn fill_settlement_table() -> Check {
    use FillStatus::*;
    let statuses = [Booked, Included, Retrying, Final, Failed];
    for side in [Side::Buy, Side::Sell] {
        for fee in [-2, 2] {
            for first in statuses {
                for next in statuses {
                    let mut l = ledger()?;
                    let r = row(1, side)?;
                    ok!(send(&mut l, prepare(r)?));
                    let t = RestTrade {
                        fee_micros: fee,
                        ..trade(r, 1, first)?
                    };
                    ok!(send(&mut l, event(t)));
                    let before = l.clone();
                    let result = send(&mut l, event(RestTrade { status: next, ..t }));
                    if first != next && (matches!(first, Final | Failed) || next == Booked) {
                        check!(matches!(result, Err(LoopError::Invalid(_))) && l == before);
                        continue;
                    }
                    check!(
                        result
                            == Ok(if first == next {
                                Applied::Duplicate
                            } else {
                                Applied::Changed
                            })
                    );
                    let s = ok!(l.snapshot());
                    let effect = (if side == Side::Buy { -10i64 } else { 10 })
                        .checked_sub(fee)
                        .ok_or("fee")?;
                    check!(s.cash.settled.micros() == if next == Final { effect } else { 0 });
                    check!(
                        s.cash.inflight.micros()
                            == if matches!(next, Final | Failed) {
                                0
                            } else {
                                effect
                            }
                    );
                    let remaining = if next == Failed { 100 } else { 80 };
                    check!(s.orders.get(&r.order).map(|o| o.remaining.micros()) == Some(remaining));
                    check!(
                        s.cash.reserved.micros()
                            == if side == Side::Buy { remaining / 2 } else { 0 }
                    );
                }
            }
        }
    }
    Ok(())
}
#[test]
fn cancel_zombie_and_epoch() -> Check {
    let mut l = ledger()?;
    let mut r = row(1, Side::Sell)?;
    r.original = ok!(Qty::new(103));
    let order = r.order;
    for e in [
        prepare(r)?,
        LedgerEvent::Accepted { order },
        LedgerEvent::CancelWanted { order },
        LedgerEvent::CancelRequested {
            order,
            at: Stamp {
                epoch: Epoch(1),
                at: MonoNs(100),
            },
        },
    ] {
        ok!(send(&mut l, e));
    }
    for (now, total) in [(99, -103), (1_499_000_100, -103), (1_500_000_100, -21)] {
        check!(
            ok!(l.exposure(r.instrument, ExposureView::Quote, MonoNs(now))).worst_short_micros
                == total
        );
        check!(
            ok!(l.exposure(r.instrument, ExposureView::Risk, MonoNs(now))).worst_short_micros
                == -103
        );
        check!(ok!(l.tick_zombies(MonoNs(now))) == if total == -21 { vec![order] } else { vec![] });
    }
    ok!(l.begin_epoch(Epoch(2)));
    check!(
        ok!(l.exposure(r.instrument, ExposureView::Quote, MonoNs(u64::MAX))).worst_short_micros
            == -103
    );
    ok!(send(&mut l, LedgerEvent::CancelConfirmed { order }));
    check!(
        ok!(l.exposure(r.instrument, ExposureView::Quote, MonoNs(u64::MAX))).worst_short_micros
            == 0
    );
    Ok(())
}
#[test]
fn reconcile_and_unknown_orders() -> Check {
    let mut l = ledger()?;
    let r = row(1, Side::Buy)?;
    let order = r.order;
    for e in [
        prepare(r)?,
        LedgerEvent::Unknown { order },
        LedgerEvent::UnknownHeld { order },
    ] {
        ok!(send(&mut l, e));
        let blocked = !matches!(e, LedgerEvent::Prepared { .. });
        check!(ok!(l.risk_blocked(r.instrument, r.side)) == blocked);
        check!(ok!(l.unknown_orders()) == if blocked { vec![order] } else { vec![] });
    }
    for lookup in [
        HashLookup::Inconclusive,
        HashLookup::Found(RestOrder {
            price: Price::new(3000),
            ..r
        }),
    ] {
        let before = l.clone();
        let report = ok!(l.reconcile(&RestView {
            looked_up: vec![(order, lookup)],
            ..rest()
        }));
        check!(
            report.requery == vec![order]
                && report.drift == vec![Drift::NotListed(order)]
                && l == before
        );
    }
    let mut rows = RestView {
        listed: vec![r],
        looked_up: vec![(order, HashLookup::Found(r))],
        ..rest()
    };
    ok!(l.reconcile(&rows));
    check!(ok!(l.unknown_orders()).is_empty());
    let matched = RestOrder {
        size_matched_micros: 20,
        status: RestOrderStatus::Canceled,
        ..r
    };
    rows.listed = vec![matched];
    rows.looked_up = vec![(order, HashLookup::Found(matched))];
    let report = ok!(l.reconcile(&rows));
    check!(
        report.drift
            == vec![Drift::MatchedMismatch {
                order,
                local_micros: 0,
                rest_micros: 20
            }]
            && report.requery == vec![order]
    );
    let t = trade(r, 1, FillStatus::Booked)?;
    rows.trades = vec![t];
    check!(ok!(l.reconcile(&rows))
        .drift
        .contains(&Drift::FillMissing(t.key)));
    check!(ok!(l.snapshot()).orders.is_empty());
    rows.trades = vec![RestTrade {
        status: FillStatus::Final,
        ..t
    }];
    check!(ok!(l.reconcile(&rows)).drift == vec![Drift::FillStatusChanged(t.key)]);
    let foreign = row(2, Side::Sell)?;
    let report = ok!(l.reconcile(&RestView {
        listed: vec![foreign],
        trades: vec![trade(foreign, 2, FillStatus::Final)?],
        ..rest()
    }));
    check!(
        report.foreign_open == 1
            && report.foreign_trades == 1
            && ok!(l.snapshot()).orders.is_empty()
    );
    Ok(())
}
#[derive(Clone)]
struct History {
    closed: bool,
    row: RestOrder,
    origin: OrderOrigin,
    events: Vec<RestTrade>,
}
impl History {
    fn latest(&self) -> Vec<RestTrade> {
        let mut unique = Vec::new();
        for t in self.events.iter().rev() {
            if !unique.iter().any(|other: &RestTrade| other.key == t.key) {
                unique.push(*t);
            }
        }
        unique
    }
}
fn conservation(l: &DualLedger, histories: &[History]) -> Check {
    let s = ok!(l.snapshot());
    let mut cash = [0i64; 3];
    let [reserved, inflight, settled] = &mut cash;
    let mut buckets = std::collections::BTreeMap::<InstrumentId, Bucket>::new();
    check!(histories.iter().filter(|h| !h.closed).count() == s.orders.len());
    for h in histories {
        let mut matched = 0i64;
        let bucket = buckets.entry(h.row.instrument).or_default();
        for t in h
            .latest()
            .into_iter()
            .filter(|t| t.status != FillStatus::Failed)
        {
            matched = matched.checked_add(t.qty.micros()).ok_or("match")?;
            let (position, money) = if t.status == FillStatus::Final {
                (&mut bucket.settled_micros, &mut *settled)
            } else {
                (&mut bucket.inflight_micros, &mut *inflight)
            };
            let shares = if t.side == Side::Buy {
                t.qty.micros()
            } else {
                t.qty.micros().checked_neg().ok_or("signed qty")?
            };
            *position = position.checked_add(shares).ok_or("position")?;
            *money = money
                .checked_sub(shares / 2)
                .and_then(|m| m.checked_sub(t.fee_micros))
                .ok_or("cash")?;
        }
        let remaining = h
            .row
            .original
            .micros()
            .checked_sub(matched)
            .ok_or("remaining")?;
        check!(remaining >= 0);
        if h.closed {
            check!(!s.orders.contains_key(&h.row.order));
            continue;
        }
        let o = s.orders.get(&h.row.order).ok_or("order")?;
        check!(
            remaining >= 0
                && o.remaining.micros() == remaining
                && o.matched_micros == matched
                && o.origin == h.origin
        );
        check!(
            o.phase
                == if h.events.is_empty() {
                    OrderPhase::Prepared
                } else {
                    OrderPhase::Accepted
                }
        );
        let hold = if h.row.side == Side::Buy {
            *reserved = reserved.checked_add(remaining / 2).ok_or("reserve")?;
            &mut bucket.open_buy_micros
        } else {
            &mut bucket.open_sell_micros
        };
        *hold = hold.checked_add(remaining).ok_or("hold")?;
    }
    check!(
        s.buckets == buckets
            && cash
                == [
                    s.cash.reserved.micros(),
                    s.cash.inflight.micros(),
                    s.cash.settled.micros()
                ]
    );
    Ok(())
}
fn roll(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
#[test]
fn conservation_after_every_event() -> Check {
    let mut seed = 0xab4f_9213_cca6;
    for _ in 0..2000 {
        let mut l = ledger()?;
        let mut histories = vec![];
        for id in 1..=3 {
            let r = row(
                id,
                if roll(&mut seed) & 1 == 0 {
                    Side::Buy
                } else {
                    Side::Sell
                },
            )?;
            ok!(send(&mut l, prepare(r)?));
            histories.push(History {
                closed: false,
                row: r,
                origin: OrderOrigin::JournalProven {
                    run: ok!(RunId::new(1)),
                    prepared_seq: id.into(),
                },
                events: vec![],
            });
            conservation(&l, &histories)?;
        }
        for _ in 0..25 {
            let index = ok!(usize::try_from(roll(&mut seed) % 3));
            let h = histories.get_mut(index).ok_or("order")?;
            if !h.closed && roll(&mut seed) & 3 == 0 {
                let order = h.row.order;
                let close = if h.events.is_empty() {
                    LedgerEvent::Rejected { order }
                } else {
                    LedgerEvent::CancelConfirmed { order }
                };
                ok!(send(&mut l, close));
                h.closed = true;
                conservation(&l, &histories)?;
                continue;
            }
            let slot = ok!(u8::try_from(roll(&mut seed) % 4));
            let id = h
                .row
                .order
                .hash
                .first()
                .ok_or("hash")?
                .checked_mul(4)
                .and_then(|v| v.checked_add(slot))
                .ok_or("key")?;
            use FillStatus::*;
            let status = match roll(&mut seed) % 5 {
                0 => Booked,
                1 => Included,
                2 => Retrying,
                3 => Final,
                _ => Failed,
            };
            let t = trade(h.row, id, status)?;
            let old = h
                .events
                .iter()
                .rev()
                .find(|e| e.key == t.key)
                .map(|e| e.status);
            let before = l.clone();
            let result = send(&mut l, event(t));
            if old == Some(status) {
                check!(result == Ok(Applied::Duplicate));
            } else if matches!(old, Some(Final | Failed)) || old.is_some() && status == Booked {
                check!(matches!(result, Err(LoopError::Invalid(_))) && l == before);
            } else {
                check!(result == Ok(Applied::Changed));
                h.events.push(t);
            }
            conservation(&l, &histories)?;
        }
    }
    Ok(())
}
#[test]
fn cash_headroom_counts_only_pending_buys_and_quote_soft_release() -> Check {
    let mut l = ledger()?;
    let buy = row(1, Side::Buy)?;
    let sell = row(2, Side::Sell)?;
    for r in [buy, sell] {
        ok!(send(&mut l, prepare(r)?));
    }
    let t = trade(buy, 1, FillStatus::Booked)?;
    ok!(send(&mut l, event(t)));
    ok!(send(&mut l, event(trade(sell, 2, FillStatus::Booked)?)));
    ok!(send(
        &mut l,
        LedgerEvent::CancelRequested {
            order: buy.order,
            at: Stamp {
                epoch: Epoch(1),
                at: MonoNs(0)
            }
        }
    ));
    let now = MonoNs(1_500_000_000);
    check!(ok!(l.cash_headroom(ExposureView::Risk, now)).micros() == 48);
    check!(ok!(l.cash_headroom(ExposureView::Quote, now)).micros() == 80);
    ok!(send(
        &mut l,
        event(RestTrade {
            status: FillStatus::Final,
            ..t
        })
    ));
    check!(ok!(l.cash_headroom(ExposureView::Risk, now)).micros() == 60);
    Ok(())
}

#[test]
fn rest_fully_matched_with_booked_fills_closes() -> Check {
    for side in [Side::Buy, Side::Sell] {
        let mut l = ledger()?;
        let r = row(1, side)?;
        ok!(send(&mut l, prepare(r)?));
        let partial = trade(r, 1, FillStatus::Booked)?;
        ok!(send(&mut l, event(partial)));
        // Failed restores remaining and subtracts the same quantity from matched.
        // Booking the last fill therefore always closes before lookup runs.
        ok!(send(
            &mut l,
            event(RestTrade {
                status: FillStatus::Failed,
                ..partial
            })
        ));
        let full = RestOrder {
            status: RestOrderStatus::Matched,
            size_matched_micros: r.original.micros(),
            ..r
        };
        let last = RestTrade {
            qty: r.original,
            ..trade(r, 2, FillStatus::Booked)?
        };
        let report = ok!(l.reconcile(&RestView {
            listed: vec![r],
            trades: vec![last],
            looked_up: vec![(r.order, HashLookup::Found(full))],
        }));
        let s = ok!(l.snapshot());
        let bucket = s.buckets.get(&r.instrument).ok_or("missing bucket")?;
        check!(
            bucket.open_buy_micros == 0
                && bucket.open_sell_micros == 0
                && s.cash.reserved.micros() == 0
        );
        check!(!s.orders.contains_key(&r.order) && !report.requery.contains(&r.order));
        check!(report.drift == vec![Drift::FillMissing(last.key)]);
    }
    Ok(())
}

fn check_matched_hold(l: &mut DualLedger, listed: RestOrder, found: RestOrder) -> Check {
    let before = l.clone();
    let report = ok!(l.reconcile(&RestView {
        listed: vec![listed],
        looked_up: vec![(listed.order, HashLookup::Found(found))],
        ..rest()
    }));
    check!(*l == before && report.requery.contains(&listed.order));
    Ok(())
}

#[test]
fn rest_matched_with_missing_fill_evidence_keeps_reservation() -> Check {
    let mut l = ledger()?;
    let r = row(1, Side::Buy)?;
    ok!(send(&mut l, prepare(r)?));
    let partial = trade(r, 1, FillStatus::Booked)?;
    ok!(send(&mut l, event(partial)));
    let listed = RestOrder {
        size_matched_micros: partial.qty.micros(),
        ..r
    };
    for matched in [r.original.micros(), partial.qty.micros()] {
        check_matched_hold(
            &mut l,
            listed,
            RestOrder {
                status: RestOrderStatus::Matched,
                size_matched_micros: matched,
                ..r
            },
        )?;
    }
    Ok(())
}

#[test]
fn rest_matched_with_mismatched_terms_does_not_close() -> Check {
    let mut l = ledger()?;
    let r = row(1, Side::Buy)?;
    ok!(send(&mut l, prepare(r)?));
    let full = RestOrder {
        status: RestOrderStatus::Matched,
        size_matched_micros: r.original.micros(),
        ..r
    };
    for found in [
        RestOrder {
            instrument: row(2, Side::Buy)?.instrument,
            ..full
        },
        RestOrder {
            side: Side::Sell,
            ..full
        },
        RestOrder {
            price: Price::new(4999),
            ..full
        },
        RestOrder {
            original: ok!(Qty::new(102)),
            size_matched_micros: 102,
            ..full
        },
    ] {
        check_matched_hold(&mut l, r, found)?;
    }
    Ok(())
}

#[test]
fn missing_bucket_has_zero_exposure() -> Check {
    let l = ledger()?;
    for view in [ExposureView::Risk, ExposureView::Quote] {
        let exposure = ok!(l.exposure(row(1, Side::Buy)?.instrument, view, MonoNs(0)));
        check!(exposure.worst_long_micros == 0 && exposure.worst_short_micros == 0);
    }
    Ok(())
}

fn canceled(side: Side) -> Result<(DualLedger, RestOrder), String> {
    let mut l = ledger()?;
    let r = row(1, side)?;
    let order = r.order;
    for e in [
        prepare(r)?,
        LedgerEvent::Accepted { order },
        LedgerEvent::CancelConfirmed { order },
    ] {
        ok!(send(&mut l, e));
    }
    Ok((l, r))
}

fn check_late(l: &DualLedger, r: RestOrder, status: FillStatus) -> Check {
    let s = ok!(l.snapshot());
    let b = s.buckets.get(&r.instrument).ok_or("bucket")?;
    let (shares, cash) = if r.side == Side::Buy {
        (20, -12)
    } else {
        (-20, 8)
    };
    let (pending, settled) = match status {
        FillStatus::Failed => ((0, 0), (0, 0)),
        FillStatus::Final => ((0, 0), (shares, cash)),
        _ => ((shares, cash), (0, 0)),
    };
    check!(!s.orders.contains_key(&r.order));
    check!(
        (
            b.open_buy_micros,
            b.open_sell_micros,
            s.cash.reserved.micros()
        ) == (0, 0, 0)
    );
    check!((b.inflight_micros, s.cash.inflight.micros()) == pending);
    check!((b.settled_micros, s.cash.settled.micros()) == settled);
    let position = if status == FillStatus::Failed {
        0
    } else {
        shares
    };
    for view in [ExposureView::Risk, ExposureView::Quote] {
        let e = ok!(l.exposure(r.instrument, view, MonoNs(0)));
        check!((e.worst_long_micros, e.worst_short_micros) == (position, position));
    }
    Ok(())
}

#[test]
fn late_fill_after_cancel_confirmed_via_apply() -> Check {
    for side in [Side::Buy, Side::Sell] {
        let (mut l, r) = canceled(side)?;
        ok!(send(&mut l, event(trade(r, 1, FillStatus::Booked)?)));
        check_late(&l, r, FillStatus::Booked)?;
    }
    Ok(())
}

#[test]
fn late_fill_recovered_via_reconcile() -> Check {
    for side in [Side::Buy, Side::Sell] {
        let (mut l, r) = canceled(side)?;
        let t = trade(r, 1, FillStatus::Booked)?;
        let report = ok!(l.reconcile(&RestView {
            trades: vec![t],
            ..rest()
        }));
        check!(report.drift == vec![Drift::FillMissing(t.key)]);
        check_late(&l, r, t.status)?;
    }
    Ok(())
}

#[test]
fn late_fill_overfill_after_terminal_is_invalid() -> Check {
    let (mut l, r) = canceled(Side::Buy)?;
    let first = trade(r, 1, FillStatus::Booked)?;
    let second = RestTrade {
        qty: ok!(Qty::new(82)),
        ..trade(r, 2, FillStatus::Booked)?
    };
    let before = l.clone();
    check!(
        matches!(
            l.reconcile(&RestView {
                trades: vec![first, second],
                ..rest()
            }),
            Err(LoopError::Invalid(_))
        ) && l == before
    );
    for invalid in [
        RestTrade {
            qty: ok!(Qty::new(102)),
            ..first
        },
        RestTrade {
            side: Side::Sell,
            ..first
        },
        RestTrade {
            instrument: row(2, Side::Buy)?.instrument,
            ..first
        },
    ] {
        check!(matches!(send(&mut l, event(invalid)), Err(LoopError::Invalid(_))) && l == before);
    }
    ok!(send(&mut l, event(first)));
    let before = l.clone();
    check!(matches!(send(&mut l, event(second)), Err(LoopError::Invalid(_))) && l == before);
    Ok(())
}

#[test]
fn late_fill_failed_does_not_reopen() -> Check {
    for first in [FillStatus::Booked, FillStatus::Failed] {
        let (mut l, r) = canceled(Side::Buy)?;
        let t = trade(r, 1, first)?;
        ok!(send(&mut l, event(t)));
        ok!(send(
            &mut l,
            event(RestTrade {
                status: FillStatus::Failed,
                ..t
            })
        ));
        check_late(&l, r, FillStatus::Failed)?;
        ok!(send(
            &mut l,
            event(RestTrade {
                qty: r.original,
                ..trade(r, 2, FillStatus::Booked)?
            })
        ));
    }
    Ok(())
}

#[test]
fn late_fill_later_status_update() -> Check {
    use FillStatus::*;
    let (mut l, r) = canceled(Side::Sell)?;
    for status in [Booked, Included, Retrying, Final] {
        ok!(send(&mut l, event(trade(r, 1, status)?)));
        check_late(&l, r, status)?;
    }
    Ok(())
}

#[test]
fn late_fill_after_rejected_or_proven_unsent() -> Check {
    let r = row(1, Side::Buy)?;
    let order = r.order;
    for close in [
        LedgerEvent::Rejected { order },
        LedgerEvent::ProvenUnsent { order },
    ] {
        let mut l = ledger()?;
        ok!(send(&mut l, prepare(r)?));
        ok!(send(&mut l, close));
        ok!(send(&mut l, event(trade(r, 1, FillStatus::Booked)?)));
        check_late(&l, r, FillStatus::Booked)?;
    }
    Ok(())
}

#[test]
fn pre_close_fill_failure_preserves_close_remainder() -> Check {
    for size in [20, 100] {
        let mut l = ledger()?;
        let r = row(1, Side::Buy)?;
        ok!(send(&mut l, prepare(r)?));
        let early = RestTrade {
            qty: ok!(Qty::new(size)),
            ..trade(r, 1, FillStatus::Booked)?
        };
        ok!(send(&mut l, event(early)));
        if size < 100 {
            ok!(send(
                &mut l,
                LedgerEvent::CancelConfirmed { order: r.order }
            ));
        }
        ok!(send(
            &mut l,
            event(RestTrade {
                status: FillStatus::Failed,
                ..early
            })
        ));
        let late = trade(r, 2, FillStatus::Booked)?;
        if size < 100 {
            ok!(send(
                &mut l,
                event(RestTrade {
                    qty: ok!(Qty::new(80)),
                    ..late
                })
            ));
        }
        let before = l.clone();
        check!(
            matches!(
                send(&mut l, event(trade(r, 3, FillStatus::Booked)?)),
                Err(LoopError::Invalid(_))
            ) && l == before
        );
    }
    Ok(())
}
