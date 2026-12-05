//! Bounded read workers. They own neither paper cash nor a venue trading client.
use super::{now_ms, Event, Market, Profile, Series};
use crate::calibrated_replay::store::{Outcome, Payout, State};
use crate::{require, Error, Result};
use pm_feeds::{paper_market_outcome, BinanceHistory, BinanceSymbol};
use pm_oms::strategy::{fair_value, Point};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

type Pair = [BinanceHistory; 2];
type SettlementRead = JoinHandle<Result<Option<Payout>>>;

struct Reference {
    histories: Arc<Mutex<Pair>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Reference {
    fn start(include_eth: bool) -> Result<Self> {
        let empty = || {
            [
                BinanceHistory::new(BinanceSymbol::BtcUsdt),
                BinanceHistory::new(BinanceSymbol::EthUsdt),
            ]
        };
        let histories = Arc::new(Mutex::new(empty()));
        let stop = Arc::new(AtomicBool::new(false));
        let service_stop = stop.clone();
        let service_histories = histories.clone();
        let thread = std::thread::Builder::new()
            .name("paper-binance".into())
            .spawn(move || {
                let mut history = empty();
                let active = if include_eth { 2 } else { 1 };
                while !service_stop.load(Ordering::Relaxed) {
                    let start = Instant::now();
                    for reader in history.iter_mut().take(active) {
                        if service_stop.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Err(error) =
                            now_ms().and_then(|at| reader.refresh(at).map_err(Error::from))
                        {
                            eprintln!("paper reference feed read: {error}");
                        }
                    }
                    if let Ok(mut shared) = service_histories.lock() {
                        *shared = history.clone();
                    } else {
                        return;
                    }
                    std::thread::park_timeout(
                        Duration::from_secs(1).saturating_sub(start.elapsed()),
                    );
                }
            })?;
        Ok(Self {
            histories,
            stop,
            thread: Some(thread),
        })
    }

    fn fair(&self, series: Series, start: u64, at: u64) -> Option<i64> {
        let snapshot = self.histories.lock().ok()?;
        let source = if series == Series::Btc5 {
            snapshot.first()?
        } else {
            snapshot.get(1)?
        };
        let points = |values: &std::collections::VecDeque<pm_feeds::BinancePoint>| {
            values
                .iter()
                .filter(|point| point.at_ms <= at)
                .map(|point| Point {
                    at_ms: point.at_ms,
                    price_micros: point.price_micros,
                })
                .collect::<Vec<_>>()
        };
        fair_value(
            &points(source.spot()),
            &points(source.twap()),
            start,
            300,
            at,
        )
        .ok()
        .map(|m| m.probability_ppt)
    }
}
impl Drop for Reference {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.thread.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

pub(super) struct Workers {
    reference: Option<Reference>,
    settlement: Option<(String, SettlementRead)>,
    cursor: Option<String>,
    next_read_ms: u64,
}

impl Workers {
    pub(super) fn new(profile: Profile, series: &[Series]) -> Result<Self> {
        let reference = if matches!(profile, Profile::DualMm | Profile::Wvm) {
            Some(Reference::start(series.contains(&Series::Eth5))?)
        } else {
            None
        };
        Ok(Self {
            reference,
            settlement: None,
            cursor: None,
            next_read_ms: 0,
        })
    }

    pub(super) fn fair(&mut self, series: Series, start: u64, at: u64) -> Option<i64> {
        self.reference.as_ref()?.fair(series, start, at)
    }

    pub(super) fn settlement(&mut self, state: &State, at: u64) -> Result<Option<Event>> {
        let mut event = None;
        if self
            .settlement
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
        {
            let (condition_id, worker) = self
                .settlement
                .take()
                .ok_or(Error::Invalid("paper settlement worker missing"))?;
            match worker
                .join()
                .map_err(|_| Error::Invalid("paper settlement worker failed"))?
            {
                Ok(Some(payout)) => {
                    event = Some(Event::Settlement {
                        at_ms: at,
                        condition_id,
                        payout,
                    })
                }
                Ok(None) => (),
                Err(err) => eprintln!("paper settlement pending {condition_id}: {err}"),
            }
        }
        if self.settlement.is_some() || at < self.next_read_ms {
            return Ok(event);
        }
        let ready = |row: &&super::super::Window| {
            row.payout.is_none()
                && row
                    .market
                    .end_ms()
                    .is_ok_and(|end| at >= end.saturating_add(30_000))
        };
        let choice = state
            .windows
            .values()
            .filter(ready)
            .find(|row| {
                self.cursor
                    .as_ref()
                    .is_none_or(|last| &row.market.condition_id > last)
            })
            .or_else(|| state.windows.values().find(ready));
        if let Some(row) = choice {
            let market = row.market.clone();
            let condition = market.condition_id.clone();
            self.cursor = Some(condition.clone());
            self.next_read_ms = at.saturating_add(2_000);
            let worker = std::thread::Builder::new()
                .name("paper-settlement".into())
                .spawn(move || resolve(market))?;
            self.settlement = Some((condition, worker));
        }
        Ok(event)
    }
}
impl Drop for Workers {
    fn drop(&mut self) {
        if let Some((_, worker)) = self.settlement.take() {
            let _ = worker.join();
        }
    }
}

fn resolve(market: Market) -> Result<Option<Payout>> {
    let hex_condition = market
        .condition_id
        .strip_prefix("0x")
        .ok_or(Error::Invalid("paper resolution condition prefix"))?;
    let mut condition = [0; 32];
    hex::decode_to_slice(hex_condition, &mut condition)
        .map_err(|_| Error::Invalid("paper resolution condition encoding"))?;
    let Some(fact) = paper_market_outcome(
        condition,
        &market.slug,
        &market.up_token,
        &market.down_token,
    )?
    else {
        return Ok(None);
    };
    // Same public winner as the Python Paper worker. CLOB does not supply an
    // execution receipt or a resolved-at timestamp here, so store observation time.
    let observed = now_ms()?;
    require(
        observed >= market.end_ms()?,
        "paper resolution observed before close",
    )?;
    Ok(Some(Payout {
        winner: if fact.up_won {
            Outcome::Up
        } else {
            Outcome::Down
        },
        resolved_at_ms: observed,
        evidence_sha256: hex::encode(pm_codec::sha256(&fact.evidence)),
        yes_fraction_micros: None,
    }))
}
