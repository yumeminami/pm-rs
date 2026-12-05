//! Discover aligned windows independently and keep metadata polling off the book lanes.
use super::{books, now, Output};

use pm_feeds::{
    gamma::{self, WindowMetadata},
    StreamConfig,
};
use pm_strategy::{Asset, Event, OutcomeId, StrikeSource, Window, WindowId};
use pm_types::InstrumentId;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    thread::{self, JoinHandle},
};

#[derive(Clone)]
pub(super) struct Endpoints {
    pub gamma: String,
    pub market: String,
    pub book: String,
}

pub(super) fn slug(id: WindowId) -> String {
    let name = match id.asset {
        Asset::Btc => "btc",
        Asset::Eth => "eth",
    };
    format!("{name}-updown-{}m-{}", id.len_s / 60, id.t0_s)
}

pub(super) fn discover(output: Output, asset: Asset, len_s: u32, endpoints: &Endpoints) {
    let len = u64::from(len_s);
    let Ok(step) = usize::try_from(len_s) else {
        return;
    };
    let mut jobs: BTreeMap<u64, JoinHandle<()>> = BTreeMap::new();
    let mut previous = 0_u64;
    while output.running() {
        let second = now() / 1000;
        let current = second.saturating_sub(second.checked_rem(len).unwrap_or_default());
        let first = current.max(if previous == 0 {
            current
        } else {
            previous.saturating_add(len)
        });
        let last = if len_s == 300 {
            current.saturating_add(len)
        } else {
            current
        };
        for t0_s in (first..=last).step_by(step) {
            let id = WindowId { asset, len_s, t0_s };
            let out = output.clone();
            let endpoints = endpoints.clone();
            if let Ok(job) =
                thread::Builder::new().spawn(move || window(out, id, &endpoints, t0_s > current))
            {
                jobs.insert(t0_s, job);
            } else {
                output.status.discovery_missed.fetch_add(1, Relaxed);
            }
        }
        previous = previous.max(last);
        jobs.retain(|_, job| !job.is_finished());
        output.wait_until(current.saturating_add(len).saturating_mul(1000));
    }
    for (_, job) in jobs {
        let _ = job.join();
    }
}

fn acquire(
    output: &Output,
    id: WindowId,
    endpoints: &Endpoints,
    slug: &str,
) -> Option<WindowMetadata> {
    let cutoff = id.t0_s.saturating_add(60).saturating_mul(1000);
    let mut first = true;
    while output.running() && (first || now() <= cutoff) {
        first = false;
        let start = now();
        if let Ok(Some(metadata)) = gamma::window(&endpoints.gamma, slug) {
            return Some(metadata);
        }
        output.wait_until(start.saturating_add(5000));
    }
    None
}

fn window(output: Output, id: WindowId, endpoints: &Endpoints, next: bool) {
    let slug = slug(id);
    let Some(metadata) = acquire(&output, id, endpoints, &slug) else {
        if output.running() {
            output.status.discovery_missed.fetch_add(1, Relaxed);
        }
        return;
    };
    let at_ms = now();
    let open = id.t0_s.saturating_mul(1000);
    if next && open.saturating_sub(at_ms) < 60_000 {
        output.status.discovery_late.fetch_add(1, Relaxed);
    }
    let market = &metadata.market;
    let [first, second] = market.instruments;
    let (up, down) = if market.selected == 0 {
        (first, second)
    } else {
        (second, first)
    };
    let (Ok(up), Ok(down)) = (InstrumentId::new(up), InstrumentId::new(down)) else {
        return;
    };
    let Some((up_id, down_id)) = tokens(id) else {
        return;
    };
    output.critical(Event::WindowOpen {
        at_ms,
        window: Window {
            id,
            len_s: id.len_s,
            up: up_id,
            down: down_id,
            tick_pips: market.tick_pips,
            min_size_micros: market.minimum_micros,
            fee_rate_ppm: metadata.fee.map_or(0, |fee| fee.rate_ppm),
            k_micros: None,
        },
    });
    let rate = AtomicU32::new(u32::MAX);
    publish_fee(&output, id, &metadata, &rate);
    let end = open.saturating_add(u64::from(id.len_s) * 1000);
    let config = StreamConfig {
        version: 1,
        endpoint: endpoints.market.clone(),
        condition_id: condition_hex(market.condition),
        proxy: None,
    };
    thread::scope(|scope| {
        for (token, instrument) in [(up_id, up), (down_id, down)] {
            let context = books::Lane {
                token,
                instrument,
                config: &config,
                output: &output,
                book_origin: &endpoints.book,
                end: end.saturating_add(30_000),
                rate: &rate,
                condition: market.condition,
            };
            scope.spawn(move || context.run());
        }
        Monitor::new(id, &output, endpoints, &slug, &metadata, &rate).run();
    });
}

// An aligned epoch slot and the asset/horizon bits give repeatable IDs on restart.
fn tokens(id: WindowId) -> Option<(OutcomeId, OutcomeId)> {
    let family = match (id.asset, id.len_s) {
        (Asset::Btc, 300) => 0,
        (Asset::Btc, _) => 2,
        (Asset::Eth, 300) => 4,
        (Asset::Eth, _) => 6,
    };
    let up = u32::try_from(id.t0_s / 300)
        .ok()?
        .checked_mul(8)?
        .checked_add(family)?;
    Some((OutcomeId(up), OutcomeId(up.checked_add(1)?)))
}

pub(super) fn recover(output: Output, id: WindowId, origin: &str) {
    let slug = slug(id);
    let end = id
        .t0_s
        .saturating_add(u64::from(id.len_s))
        .saturating_mul(1000);
    output.wait_until(end.saturating_add(5000));
    while output.running() && now() <= end.saturating_add(21_600_000) {
        let start = now();
        if let Ok(Some(metadata)) = gamma::window(origin, &slug) {
            if let Some(up_won) = gamma_winner(&metadata) {
                output.critical(Event::WindowResolved {
                    at_ms: now(),
                    window: id,
                    up_won,
                });
                return;
            }
        }
        output.wait_until(start.saturating_add(15_000));
    }
}

fn condition_hex(condition: [u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut text = String::from("0x");
    for byte in condition {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn publish_fee(output: &Output, window: WindowId, metadata: &WindowMetadata, rate: &AtomicU32) {
    if let Some(fee) = metadata.fee {
        rate.store(fee.rate_ppm, Relaxed);
        output.critical(Event::FeeSchedule {
            at_ms: now(),
            window,
            rate_ppm: fee.rate_ppm,
            exponent: fee.exponent,
            taker_only: fee.taker_only,
        });
    } else {
        rate.store(u32::MAX, Relaxed);
    }
}

struct Monitor<'a> {
    id: WindowId,
    output: &'a Output,
    endpoints: &'a Endpoints,
    slug: &'a str,
    identity: &'a WindowMetadata,
    rate: &'a AtomicU32,
    strike_due: u64,
    fee_due: u64,
    resolution_due: u64,
    resolved: bool,
    final_seen: bool,
}

impl<'a> Monitor<'a> {
    fn new(
        id: WindowId,
        output: &'a Output,
        endpoints: &'a Endpoints,
        slug: &'a str,
        identity: &'a WindowMetadata,
        rate: &'a AtomicU32,
    ) -> Self {
        let open = id.t0_s.saturating_mul(1000);
        Self {
            id,
            output,
            endpoints,
            slug,
            identity,
            rate,
            strike_due: open.saturating_add(90_000),
            fee_due: now().saturating_add(if identity.fee.is_some() {
                300_000
            } else {
                5000
            }),
            resolution_due: open.saturating_add(
                u64::from(id.len_s)
                    .saturating_mul(1000)
                    .saturating_add(5000),
            ),
            resolved: false,
            final_seen: false,
        }
    }

    fn run(&mut self) {
        let open = self.id.t0_s.saturating_mul(1000);
        let end = open.saturating_add(u64::from(self.id.len_s) * 1000);
        while self.output.running() {
            let start = now();
            if start > open.saturating_add(600_000) {
                self.strike_due = u64::MAX;
            }
            if start > end.saturating_add(30_000) {
                self.fee_due = u64::MAX;
            }
            if start > end.saturating_add(21_600_000) || (self.resolved && self.final_seen) {
                self.resolution_due = u64::MAX;
            }
            let due = self.strike_due.min(self.fee_due).min(self.resolution_due);
            if due == u64::MAX {
                break;
            }
            if start < due {
                // Wake to retire expired tasks even if the next request is later.
                self.output.wait_until(due.min(start.saturating_add(1000)));
                continue;
            }
            let response = gamma::window(&self.endpoints.gamma, self.slug)
                .ok()
                .flatten()
                .filter(|m| {
                    m.market.condition == self.identity.market.condition
                        && m.market.instruments == self.identity.market.instruments
                        && m.market.labels == self.identity.market.labels
                });
            let at_ms = now();
            if start >= self.strike_due {
                self.strike_due = start.saturating_add(5000);
                if let Some(strike) = response.as_ref().and_then(|m| m.strike_micros) {
                    self.output.critical(Event::StrikeKnown {
                        at_ms,
                        window: self.id,
                        k_micros: strike,
                        source: StrikeSource::Gamma,
                    });
                    self.strike_due = u64::MAX;
                }
            }
            if start >= self.fee_due {
                self.fee_due = start.saturating_add(5000);
                if let Some(metadata) = &response {
                    publish_fee(self.output, self.id, metadata, self.rate);
                    if metadata.fee.is_some() {
                        self.fee_due = start.saturating_add(300_000);
                    }
                }
            }
            if start >= self.resolution_due {
                self.resolution_due = start.saturating_add(15_000);
                if let Some(metadata) = &response {
                    if !self.final_seen && metadata.final_price_micros.is_some() {
                        self.final_seen = true;
                        self.output.status.final_price_count.fetch_add(1, Relaxed);
                        let delay = at_ms.saturating_sub(end);
                        self.output
                            .status
                            .final_price_delay
                            .fetch_add(delay, Relaxed);
                        self.output.status.final_price_max.fetch_max(delay, Relaxed);
                    }
                    if !self.resolved {
                        if let Some(up_won) = gamma_winner(metadata) {
                            self.output.critical(Event::WindowResolved {
                                at_ms,
                                window: self.id,
                                up_won,
                            });
                            self.resolved = true;
                        }
                    }
                }
            }
        }
    }
}

fn gamma_winner(metadata: &WindowMetadata) -> Option<bool> {
    let market = &metadata.market;
    if !market.closed || market.accepting {
        return None;
    }
    let [first, second] = market.prices_micros;
    match [first, second] {
        [1_000_000, 0] => Some(market.selected == 0),
        [0, 1_000_000] => Some(market.selected == 1),
        _ => None,
    }
}
