//! Convert per-token stream facts into runner observations and independently verify depth.
use super::{now, Output};
use crate::{
    runner::{GapCause, Observation},
    summary::LiveObservation,
};
use pm_feeds::{book_snapshot, BookTracker, MarketFact, MarketStream, StreamConfig, StreamEvent};
use pm_strategy::{
    book::{Book, Level},
    Event, Gap, OutcomeId, Print, TakerSide,
};
use pm_types::{BookLevel, DepthBook, InstrumentId, Side};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::Duration,
};

pub(super) struct Lane<'a> {
    pub token: OutcomeId,
    pub instrument: InstrumentId,
    pub config: &'a StreamConfig,
    pub output: &'a Output,
    pub book_origin: &'a str,
    pub end: u64,
    pub rate: &'a AtomicU32,
    pub condition: [u8; 32],
}

impl Lane<'_> {
    pub fn run(self) {
        let (request, requests) = mpsc::sync_channel(1);
        let (reply, replies) = mpsc::sync_channel(1);
        thread::scope(|scope| {
            let lane = &self;
            scope.spawn(move || {
                while requests.recv().is_ok() {
                    let book =
                        book_snapshot::read(lane.book_origin, lane.instrument, lane.condition);
                    if reply.try_send(book).is_err() {
                        break;
                    }
                }
            });
            if self.follow(request, replies).is_err() && self.output.running() {
                self.gap(now(), GapCause::Disconnect);
            }
        });
    }

    fn follow(
        &self,
        request: SyncSender<()>,
        replies: Receiver<pm_feeds::Result<DepthBook>>,
    ) -> pm_feeds::Result<()> {
        let mut stream = MarketStream::start(self.config, self.instrument)?;
        let mut tracker = BookTracker::new(self.config.binding(self.instrument)?)?;
        let mut verify = now().saturating_add(60_000);
        let mut recovering = None;
        let mut side = PrintSide::default();
        let mut history = VecDeque::new();
        let mut snapshot = None;
        while self.output.running() && now() < self.end {
            if let Some(delivery) = stream.take()? {
                let at_ms = match &delivery.event {
                    StreamEvent::Frame { received_ns, .. } => received_ns / 1_000_000,
                    _ => now(),
                };
                let generation = delivery.event.generation();
                let notice = !matches!(&delivery.event, StreamEvent::Frame { .. });
                let previous = top(tracker.depth());
                let (facts, bad) = tracker.apply_diagnosed(&delivery.event)?;
                if bad.is_some() || notice {
                    side = PrintSide::default();
                    history.clear();
                    if recovering != Some(generation) {
                        self.gap(at_ms, GapCause::Disconnect);
                    }
                    if bad.is_some() {
                        recovering = Some(generation);
                        stream.resnapshot(generation)?;
                    }
                } else if recovering != Some(generation) {
                    let mut fees = tracker.trade_fees().iter();
                    let current = top(tracker.depth());
                    if facts.iter().any(|fact| {
                        matches!(
                            fact,
                            MarketFact::Snapshot { .. } | MarketFact::Changes { .. }
                        )
                    }) {
                        side.depth(at_ms, previous.as_ref(), current.as_ref());
                        if let Some(time) = tracker.depth().timestamp_ms() {
                            if history.len() == 2048 {
                                history.pop_front();
                            }
                            history.push_back((time, TopFive::from(tracker.depth())));
                        }
                    }
                    for fact in facts {
                        let delivered = match fact {
                            MarketFact::Snapshot { .. } | MarketFact::Changes { .. } => {
                                current.as_ref().is_none_or(|book| {
                                    self.output.send(Event::Book {
                                        at_ms,
                                        token: self.token,
                                        book: book.clone(),
                                        fresh: now().saturating_sub(at_ms) <= 3000,
                                    })
                                })
                            }
                            MarketFact::Trade {
                                price,
                                side: taker,
                                size,
                                ..
                            } => {
                                let rate = self.rate.load(Relaxed);
                                let bps = fees.next().copied().flatten();
                                size.filter(|_| now().saturating_sub(at_ms) <= 2000)
                                    .is_none_or(|size| {
                                        let print = Print {
                                            token: self.token,
                                            at_ms,
                                            price_pips: price.pips(),
                                            size_micros: size.micros(),
                                            wallet_tag: None,
                                            side: if taker == Side::Buy {
                                                TakerSide::Buy
                                            } else {
                                                TakerSide::Sell
                                            },
                                        };
                                        side.prints.push_back(print);
                                        if side.prints.len() > 8192 {
                                            side.prints.pop_front();
                                        }
                                        let mut observation =
                                            Observation::from(Event::Print(print));
                                        if let Some(bps) = bps.filter(|_| rate != u32::MAX) {
                                            observation.live = Some(LiveObservation::TradeFee {
                                                bps,
                                                rate_ppm: rate,
                                            });
                                        }
                                        self.output.send(observation)
                                    })
                            }
                            MarketFact::Tick { .. } => true,
                        };
                        if !delivered {
                            recovering = Some(generation);
                            side = PrintSide::default();
                            self.gap(now(), GapCause::Disconnect);
                            stream.resnapshot(generation)?;
                            break;
                        }
                    }
                }
                side.report(self.output, at_ms);
            } else {
                side.report(self.output, now());
                thread::sleep(Duration::from_millis(5));
            }
            if let Ok(reply) = replies.try_recv() {
                match reply {
                    Ok(depth) => {
                        snapshot = depth
                            .timestamp_ms()
                            .map(|time| (time, TopFive::from(&depth), now()))
                    }
                    Err(_) => {
                        self.output
                            .status
                            .book_checks_unavailable
                            .fetch_add(1, Relaxed);
                    }
                }
            }
            if let Some((time, rest, received)) = snapshot {
                let caught_up = history.back().is_some_and(|(stamp, _)| *stamp >= time);
                if caught_up || now().saturating_sub(received) >= 250 {
                    snapshot = None;
                    let comparable = history.iter().rev().find(|(stamp, _)| *stamp <= time);
                    if tracker.ready() && recovering != Some(tracker.generation()) {
                        if let Some((_, depth)) = comparable {
                            if self.verify(*depth, rest, history.back().map(|(_, latest)| *latest))
                            {
                                recovering = Some(tracker.generation());
                                stream.resnapshot(tracker.generation())?;
                            }
                        } else {
                            self.output
                                .status
                                .book_checks_unavailable
                                .fetch_add(1, Relaxed);
                        }
                    } else {
                        self.output
                            .status
                            .book_checks_unavailable
                            .fetch_add(1, Relaxed);
                    }
                }
            }
            let at = now();
            if at >= verify {
                verify = at.saturating_add(60_000);
                if request.try_send(()).is_err() {
                    self.output
                        .status
                        .book_checks_unavailable
                        .fetch_add(1, Relaxed);
                }
            }
        }
        stream.request_stop();
        stream.finish()?;
        Ok(())
    }

    fn gap(&self, at_ms: u64, cause: GapCause) {
        let mut observation = Observation::from(Event::FeedGap {
            at_ms,
            gap: Gap::Token(self.token),
        });
        observation.gap_cause = Some(cause);
        self.output.critical(observation);
    }

    fn verify(&self, depth: TopFive, rest: TopFive, latest: Option<TopFive>) -> bool {
        self.output.status.book_checks.fetch_add(1, Relaxed);
        if depth.mismatch(rest) {
            self.gap(now(), GapCause::BookMismatch);
            true
        } else {
            if latest == Some(depth) {
                self.output.send(Event::BookVerified {
                    at_ms: now(),
                    token: self.token,
                });
            }
            false
        }
    }
}

fn top(depth: &DepthBook) -> Option<Book> {
    let convert = |(price, size): BookLevel| Level {
        price,
        size_micros: size.micros(),
    };
    Book::new(
        depth.bids().rev().take(10).map(convert).collect(),
        depth.asks().take(10).map(convert).collect(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TopFive {
    bid: Option<u32>,
    ask: Option<u32>,
    bid_size: i128,
    ask_size: i128,
}

impl From<&DepthBook> for TopFive {
    fn from(book: &DepthBook) -> Self {
        let total = |(_, qty): BookLevel| i128::from(qty.micros());
        Self {
            bid: book.best_bid().map(|l| l.0.pips()),
            ask: book.best_ask().map(|l| l.0.pips()),
            bid_size: book.bids().rev().take(5).map(total).sum(),
            ask_size: book.asks().take(5).map(total).sum(),
        }
    }
}

impl TopFive {
    fn mismatch(self, rest: Self) -> bool {
        self.bid != rest.bid
            || self.ask != rest.ask
            || [
                (self.bid_size, rest.bid_size),
                (self.ask_size, rest.ask_size),
            ]
            .into_iter()
            .any(|(ws, rest)| {
                ws.abs_diff(rest).saturating_mul(100) > rest.unsigned_abs().saturating_mul(5)
            })
    }
}

#[derive(Default)]
struct PrintSide {
    prints: VecDeque<Print>,
    decreases: VecDeque<Decrease>,
}

struct Decrease {
    at: u64,
    price: u32,
    size: i64,
    bid: bool,
}

impl PrintSide {
    fn depth(&mut self, at: u64, previous: Option<&Book>, current: Option<&Book>) {
        let (Some(previous), Some(current)) = (previous, current) else {
            return;
        };
        for (old, new, bid) in [
            (previous.bids(), current.bids(), true),
            (previous.asks(), current.asks(), false),
        ] {
            for level in old {
                let size = new
                    .iter()
                    .find(|l| l.price == level.price)
                    .map_or(0, |l| l.size_micros);
                if size < level.size_micros {
                    if self.decreases.len() >= 8192 {
                        self.decreases.pop_front();
                    }
                    self.decreases.push_back(Decrease {
                        at,
                        price: level.price.pips(),
                        size: level.size_micros.saturating_sub(size),
                        bid,
                    });
                }
            }
        }
    }

    fn report(&mut self, output: &Output, now: u64) {
        while let Some(print) = self
            .prints
            .front()
            .copied()
            .filter(|p| now.saturating_sub(p.at_ms) > 250)
        {
            self.prints.pop_front();
            let mut expected = 0_i64;
            let mut opposite = 0_i64;
            for change in self.decreases.iter().filter(|d| {
                d.price == print.price_pips
                    && d.at.abs_diff(print.at_ms) <= 250
                    && d.at != print.at_ms
            }) {
                let volume = if change.bid == (print.side == TakerSide::Sell) {
                    &mut expected
                } else {
                    &mut opposite
                };
                *volume = volume.saturating_add(change.size);
            }
            let need = print.size_micros.saturating_add(1) / 2;
            let counter = match (expected >= need, opposite >= need) {
                (true, false) => &output.status.print_side_match,
                (false, true) => &output.status.print_side_opposite,
                (true, true) => &output.status.print_side_both,
                (false, false) => &output.status.print_side_neither,
            };
            counter.fetch_add(1, Relaxed);
        }
        let earliest = self.prints.front().map_or(now, |p| p.at_ms);
        self.decreases
            .retain(|d| earliest.saturating_sub(d.at) <= 250);
    }
}

#[cfg(test)]
mod tests {
    use super::TopFive;

    #[test]
    fn rest_check_detects_best_price_and_strictly_over_five_percent() {
        let rest = TopFive {
            bid: Some(4900),
            ask: Some(5100),
            bid_size: 100,
            ask_size: 100,
        };
        assert!(!TopFive {
            ask_size: 105,
            ..rest
        }
        .mismatch(rest));
        assert!(TopFive {
            ask_size: 106,
            ..rest
        }
        .mismatch(rest));
        assert!(TopFive {
            bid: Some(4800),
            ..rest
        }
        .mismatch(rest));
        assert!(TopFive {
            bid_size: 1,
            ..rest
        }
        .mismatch(TopFive {
            bid_size: 0,
            ..rest
        }));
    }
}
