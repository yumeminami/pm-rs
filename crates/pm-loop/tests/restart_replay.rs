//! Job: Compare restart at every complete journal boundary with exchange evidence.
//! Why: A durable prefix can lag fills already visible to the exchange.
//! Guarantees: The exchange and reference fold use no ledger transition methods.
//! Failure: Report the first differing snapshot or discrepancy.
//! Rejected: Treating a partial trailing record as durable. Drop its incomplete bytes.
//! Design: DESIGN.md section 14.4 restart proof.

use pm_ledger::ExecutionKey;
use pm_loop::{latest::MonoNs, ledger::*};
use pm_types::{InstrumentId, IntentId, Micros, Price, Qty, RunId, Side};

type Check = Result<(), String>;
macro_rules! ok {
    ($e:expr) => {
        $e.map_err(|err| format!("{}: {err:?}", stringify!($e)))?
    };
}
macro_rules! verify {
    ($e:expr) => {
        if !($e) {
            return Err(format!("failed at {}: {}", line!(), stringify!($e)));
        }
    };
}
fn random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
fn increment(n: &mut usize) -> Check {
    *n = n.checked_add(1).ok_or("counter overflow")?;
    Ok(())
}

#[derive(Clone)]
struct Exchange {
    row: RestOrder,
    run: RunId,
    epoch: Epoch,
    prepared: bool,
    accepted: bool,
    closed: bool,
    cancel: CancelState,
    trades: Vec<RestTrade>,
    foreign_frames: u32,
    seq: u64,
}
impl Exchange {
    fn new(seed: &mut u64, window: u64) -> Result<Self, String> {
        let side = if random(seed) & 1 == 0 {
            Side::Buy
        } else {
            Side::Sell
        };
        let order = OrderRef {
            hash: random(seed)
                .to_le_bytes()
                .repeat(4)
                .try_into()
                .map_err(|_| "hash")?,
        };
        Ok(Self {
            row: RestOrder {
                order,
                instrument: ok!(InstrumentId::new([1; 32])),
                side,
                price: Price::new(5000),
                original: ok!(Qty::new(100_000)),
                size_matched_micros: 0,
                status: RestOrderStatus::Live,
            },
            run: ok!(RunId::new(1)),
            epoch: Epoch(window),
            prepared: false,
            accepted: false,
            closed: false,
            cancel: CancelState::None,
            trades: vec![],
            foreign_frames: 0,
            seq: 0,
        })
    }
    fn fill(&self, id: u8, status: FillStatus, qty: Qty) -> Result<LedgerEvent, String> {
        Ok(LedgerEvent::Fill {
            key: ok!(ExecutionKey::new(ok!(IntentId::new(1)), &[id])),
            order: self.row.order,
            instrument: self.row.instrument,
            side: self.row.side,
            status,
            price: self.row.price,
            qty,
            fee_micros: -3,
            liquidity: Liquidity::Maker,
        })
    }
    fn journal(&self, seed: &mut u64) -> Result<Vec<LedgerEvent>, String> {
        let row = self.row;
        let order = row.order;
        let qty = ok!(Qty::new(
            i64::try_from(random(seed) % 10000)
                .map_err(|_| "qty")?
                .checked_mul(2)
                .and_then(|q| q.checked_add(2))
                .ok_or("qty")?
        ));
        let mut log = vec![
            LedgerEvent::Prepared {
                order,
                run: self.run,
                instrument: row.instrument,
                side: row.side,
                price: row.price,
                qty: row.original,
            },
            LedgerEvent::Accepted { order },
            LedgerEvent::CancelWanted { order },
            LedgerEvent::CancelRequested {
                order,
                at: Stamp {
                    epoch: self.epoch,
                    at: MonoNs(10),
                },
            },
        ];
        let mut foreign = self.fill(b'Z', FillStatus::Booked, qty)?;
        if let LedgerEvent::Fill { order, .. } = &mut foreign {
            *order = foreign_order();
        }
        log.push(foreign);
        let mut statuses = vec![
            (b'A', FillStatus::Booked),
            (b'B', FillStatus::Included),
            (b'C', FillStatus::Retrying),
        ];
        if random(seed) & 1 == 0 {
            statuses.reverse();
        }
        for (id, status) in statuses {
            let event = self.fill(id, status, qty)?;
            log.extend([event, event]);
        }
        log.push(self.fill(b'A', FillStatus::Failed, qty)?);
        log.push(self.fill(b'B', FillStatus::Final, qty)?);
        if self.epoch.0 & 1 == 0 {
            let remaining = row
                .original
                .micros()
                .checked_sub(qty.micros().checked_mul(2).ok_or("qty")?)
                .ok_or("remaining")?;
            log.push(self.fill(b'D', FillStatus::Final, ok!(Qty::new(remaining)))?);
        } else {
            log.push(LedgerEvent::CancelConfirmed { order });
            log.push(self.fill(b'L', FillStatus::Final, qty)?);
        }
        Ok(log)
    }
    fn observe(&mut self, event: LedgerEvent) -> Check {
        self.seq = self.seq.checked_add(1).ok_or("seq")?;
        match event {
            LedgerEvent::Prepared { .. } => self.prepared = true,
            LedgerEvent::Accepted { .. } => self.accepted = true,
            LedgerEvent::CancelWanted { .. } => self.cancel = CancelState::Wanted,
            LedgerEvent::CancelRequested { at, .. } => self.cancel = CancelState::Requested(at),
            LedgerEvent::CancelConfirmed { .. } => self.closed = true,
            LedgerEvent::Fill { order, .. } if order != self.row.order => {
                self.foreign_frames = self.foreign_frames.checked_add(1).ok_or("foreign")?
            }
            LedgerEvent::Fill {
                key,
                order,
                instrument,
                side,
                status,
                price,
                qty,
                fee_micros,
                liquidity,
            } => {
                self.trades.retain(|t| t.key != key);
                self.trades.push(RestTrade {
                    key,
                    order,
                    instrument,
                    side,
                    status,
                    price,
                    qty,
                    fee_micros,
                    liquidity,
                });
            }
            _ => return Err("unexpected exchange record".into()),
        }
        self.row.size_matched_micros = self
            .trades
            .iter()
            .filter(|t| t.status != FillStatus::Failed)
            .try_fold(0i64, |n, t| n.checked_add(t.qty.micros()))
            .ok_or("matches")?;
        if self.row.size_matched_micros == self.row.original.micros() {
            self.closed = true;
        }
        Ok(())
    }
    fn listed(&self) -> bool {
        self.accepted && !self.closed && self.seq >= 4
    }
    fn rest(&self) -> Result<RestView, String> {
        let mut listed = vec![RestOrder {
            order: foreign_order(),
            ..self.row
        }];
        if self.listed() {
            listed.push(self.row);
        }
        let mut trades = self.trades.clone();
        if let Some(first) = trades.first().copied() {
            trades.extend([
                first,
                RestTrade {
                    order: foreign_order(),
                    key: ok!(ExecutionKey::new(ok!(IntentId::new(2)), b"foreign")),
                    ..first
                },
            ]);
        }
        Ok(RestView {
            listed,
            looked_up: if self.accepted {
                vec![(
                    self.row.order,
                    HashLookup::Found(RestOrder {
                        status: if self.row.size_matched_micros == self.row.original.micros() {
                            RestOrderStatus::Matched
                        } else if self.closed {
                            RestOrderStatus::Canceled
                        } else {
                            RestOrderStatus::Live
                        },
                        ..self.row
                    }),
                )]
            } else {
                vec![]
            },
            trades,
        })
    }
    fn snapshot(&self, seq: u64, epoch: Epoch) -> Result<LedgerSnapshot, String> {
        let mut bucket = Bucket::default();
        let mut cash = CashBucket {
            reserved: Micros::new(0),
            inflight: Micros::new(0),
            settled: Micros::new(0),
        };
        for trade in self
            .trades
            .iter()
            .filter(|t| t.status != FillStatus::Failed)
        {
            let signed = match trade.side {
                Side::Buy => trade.qty.micros(),
                Side::Sell => trade.qty.micros().checked_neg().ok_or("qty")?,
            };
            let effect = (signed / 2)
                .checked_neg()
                .and_then(|v| v.checked_sub(trade.fee_micros))
                .ok_or("cost")?;
            let (shares, money) = if trade.status == FillStatus::Final {
                (&mut bucket.settled_micros, &mut cash.settled)
            } else {
                (&mut bucket.inflight_micros, &mut cash.inflight)
            };
            *shares = shares.checked_add(signed).ok_or("shares")?;
            *money = Micros::new(money.micros().checked_add(effect).ok_or("cash")?);
        }
        let mut orders = std::collections::BTreeMap::new();
        if self.prepared && !self.closed {
            let remaining = self
                .row
                .original
                .micros()
                .checked_sub(self.row.size_matched_micros)
                .ok_or("remaining")?;
            match self.row.side {
                Side::Buy => {
                    bucket.open_buy_micros = remaining;
                    cash.reserved = Micros::new(remaining / 2);
                }
                Side::Sell => bucket.open_sell_micros = remaining,
            }
            orders.insert(
                self.row.order,
                OpenOrder {
                    order: self.row.order,
                    origin: OrderOrigin::JournalProven {
                        run: self.run,
                        prepared_seq: 1,
                    },
                    phase: if self.accepted {
                        OrderPhase::Accepted
                    } else {
                        OrderPhase::Prepared
                    },
                    instrument: self.row.instrument,
                    side: self.row.side,
                    price: self.row.price,
                    remaining: ok!(Qty::new(remaining)),
                    matched_micros: self.row.size_matched_micros,
                    cancel: self.cancel,
                },
            );
        }
        let mut buckets = std::collections::BTreeMap::new();
        if self.prepared {
            buckets.insert(self.row.instrument, bucket);
        }
        Ok(LedgerSnapshot {
            orders,
            buckets,
            cash,
            applied_seq: seq,
            epoch,
        })
    }
}
fn foreign_order() -> OrderRef {
    OrderRef { hash: [255; 32] }
}
#[derive(Default, Debug)]
struct Counts {
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
    g: usize,
    h: usize,
    i: usize,
    cuts: usize,
}
fn discrepancies(prefix: &Exchange, truth: &Exchange) -> Vec<Drift> {
    let mut expected = vec![];
    if prefix.prepared && !prefix.closed {
        if !truth.listed() {
            expected.push(Drift::NotListed(prefix.row.order));
        } else if prefix.row.size_matched_micros != truth.row.size_matched_micros {
            expected.push(Drift::MatchedMismatch {
                order: prefix.row.order,
                local_micros: prefix.row.size_matched_micros,
                rest_micros: truth.row.size_matched_micros,
            });
        }
    }
    for trade in &truth.trades {
        match prefix.trades.iter().find(|t| t.key == trade.key) {
            None => expected.push(Drift::FillMissing(trade.key)),
            Some(old) if old.status != trade.status => {
                expected.push(Drift::FillStatusChanged(trade.key))
            }
            _ => {}
        }
    }
    expected.sort();
    expected
}
fn recovery(
    mut replay: DualLedger,
    mut live: DualLedger,
    prefix: &Exchange,
    truth: &Exchange,
    epoch: Epoch,
    n: &mut Counts,
) -> Check {
    let rest = truth.rest()?;
    ok!(live.begin_epoch(epoch));
    let report = ok!(replay.reconcile(&rest));
    ok!(live.reconcile(&rest));
    let snap = ok!(replay.snapshot());
    let mut live_snapshot = ok!(live.snapshot());
    verify!(live_snapshot.applied_seq == truth.seq && snap.applied_seq == prefix.seq);
    // REST recovers accounting. Only durable records recover ordinals.
    live_snapshot.applied_seq = prefix.seq;
    verify!(snap == live_snapshot);
    increment(&mut n.b)?;
    verify!(report.drift == discrepancies(prefix, truth));
    increment(&mut n.c)?;
    verify!(snap == truth.snapshot(prefix.seq, epoch)?);
    increment(&mut n.d)?;
    if prefix.accepted && !truth.listed() && !truth.closed {
        verify!(
            report.requery.contains(&truth.row.order) && snap.orders.contains_key(&truth.row.order)
        );
        increment(&mut n.f)?;
    }
    if matches!(prefix.cancel, CancelState::Requested(_)) && !truth.closed {
        let now = MonoNs(u64::MAX);
        verify!(ok!(replay.tick_zombies(now)).is_empty());
        verify!(
            ok!(replay.exposure(truth.row.instrument, ExposureView::Quote, now))
                == ok!(replay.exposure(truth.row.instrument, ExposureView::Risk, now))
        );
        increment(&mut n.g)?;
    }
    let expected_foreign = prefix
        .foreign_frames
        .checked_add(u32::from(!truth.trades.is_empty()))
        .ok_or("foreign")?;
    verify!(
        report.foreign_open == 1
            && report.foreign_trades == expected_foreign
            && !snap.orders.contains_key(&foreign_order())
    );
    increment(&mut n.h)?;
    for trade in truth.trades.iter().filter(|t| {
        matches!(
            t.status,
            FillStatus::Booked | FillStatus::Included | FillStatus::Retrying
        )
    }) {
        if !prefix.trades.iter().any(|t| t.key == trade.key) {
            verify!(
                snap.orders.get(&truth.row.order).map(|o| o.matched_micros)
                    == Some(truth.row.size_matched_micros)
            );
            verify!(report.drift.contains(&Drift::FillMissing(trade.key)));
            increment(&mut n.i)?;
        }
    }
    Ok(())
}
fn sequence(seed: &mut u64, window: u64, n: &mut Counts) -> Check {
    let mut prefix = Exchange::new(seed, window)?;
    let log = prefix.journal(seed)?;
    let epoch = Epoch(window.checked_add(1).ok_or("epoch")?);
    let config = LedgerConfig {
        zombie: ok!(ZombiePolicy::new(1500, 80)),
        cash_budget: Micros::new(100_000),
    };
    let mut live = ok!(DualLedger::new(config, prefix.epoch));
    for cut in 0..=log.len() {
        let mut replay = ok!(DualLedger::new(config, prefix.epoch));
        ok!(replay.begin_epoch(epoch));
        // A torn trailing record decodes to the complete prefix at this same cut.
        for (index, event) in log.iter().take(cut).enumerate() {
            let seq = u64::try_from(index)
                .map_err(|_| "seq")?
                .checked_add(1)
                .ok_or("seq")?;
            ok!(replay.apply(SequencedEvent { seq, event: *event }));
        }
        let mut durable = live.clone();
        ok!(durable.begin_epoch(epoch));
        verify!(ok!(replay.snapshot()) == ok!(durable.snapshot()));
        increment(&mut n.a)?;
        verify!(ok!(replay.snapshot()) == prefix.snapshot(prefix.seq, epoch)?);
        increment(&mut n.d)?;
        let mut truth = prefix.clone();
        // Only user frames can lag a durable outbound intent or venue reply (14.6).
        let frames = log
            .iter()
            .skip(cut)
            .take(4)
            .take_while(|e| matches!(e, LedgerEvent::Fill { .. }))
            .count();
        let bound = u64::try_from(frames)
            .map_err(|_| "window")?
            .checked_add(1)
            .ok_or("window")?;
        let sampled_lag =
            usize::try_from(random(seed).checked_rem(bound).ok_or("window")?).map_err(|_| "lag")?;
        let lag = if prefix.closed { frames } else { sampled_lag };
        let mut ahead = live.clone();
        for e in log.iter().skip(cut).take(lag) {
            truth.observe(*e)?;
            ok!(ahead.apply(SequencedEvent {
                seq: truth.seq,
                event: *e
            }));
        }
        recovery(replay, ahead, &prefix, &truth, epoch, n)?;
        increment(&mut n.cuts)?;
        if let Some(event) = log.get(cut) {
            deliver(
                &mut live,
                &mut prefix,
                *event,
                log.get(cut.checked_add(1).ok_or("cut")?),
                seed,
            )?;
        }
    }
    Ok(())
}
fn deliver(
    live: &mut DualLedger,
    prefix: &mut Exchange,
    event: LedgerEvent,
    following: Option<&LedgerEvent>,
    seed: &mut u64,
) -> Check {
    if random(seed) & 3 == 0 {
        if let Some(next) = following {
            let before = live.clone();
            let seq = prefix.seq.checked_add(2).ok_or("seq")?;
            verify!(
                matches!(
                    live.apply(SequencedEvent { seq, event: *next }),
                    Err(pm_loop::error::LoopError::Invalid(_))
                ) && *live == before
            );
        }
    }
    prefix.observe(event)?;
    let frame = SequencedEvent {
        seq: prefix.seq,
        event,
    };
    ok!(live.apply(frame));
    verify!(ok!(live.apply(frame)) == Applied::Duplicate);
    Ok(())
}
// Inject the shell fault separately: a durable preparation exists but its ledger entry is missing.
fn missing_journal_hash(seed: &mut u64) -> Check {
    let model = Exchange::new(seed, 1)?;
    let journal = model.journal(seed)?;
    let Some(LedgerEvent::Prepared { order, .. }) = journal.first() else {
        return Err("missing preparation".into());
    };
    let mut incomplete = ok!(DualLedger::new(
        LedgerConfig {
            zombie: ok!(ZombiePolicy::new(1500, 80)),
            cash_budget: Micros::new(100)
        },
        Epoch(2)
    ));
    let fill = model.fill(b'X', FillStatus::Booked, ok!(Qty::new(20)))?;
    ok!(incomplete.apply(SequencedEvent {
        seq: 1,
        event: fill
    }));
    let report = ok!(incomplete.reconcile(&model.rest()?));
    let state = ok!(incomplete.snapshot());
    verify!(
        report.foreign_trades == 1 && !state.orders.contains_key(order) && state.buckets.is_empty()
    );
    Ok(())
}
#[test]
fn restart_replay_reproduces_ledger() -> Check {
    let manifest = include_str!("../Cargo.toml");
    verify!(!manifest.contains("pm-venue") && !manifest.contains("pm-feeds"));
    let mut counts = Counts::default();
    increment(&mut counts.e)?;
    let mut seed = 0x9411_b2c3_d997;
    missing_journal_hash(&mut seed)?;
    let mut sequences = 0;
    for window in 1..=200 {
        for _ in 0..50 {
            sequence(&mut seed, window, &mut counts)?;
            increment(&mut sequences)?;
        }
    }
    verify!([
        counts.a, counts.b, counts.c, counts.d, counts.e, counts.f, counts.g, counts.h, counts.i
    ]
    .iter()
    .all(|n| *n > 0));
    println!("restart sequences={sequences} rollovers=200 {counts:?}");
    Ok(())
}
