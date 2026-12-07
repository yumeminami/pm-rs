//! Bounded read workers. They own neither paper cash nor a venue trading client.
use super::{now_ms, signals::FairValue, Event, Market, Profile, Series};
use crate::calibrated_replay::store::{Outcome, Payout, State};
use crate::{require, Error, Result};
use pm_feeds::{paper_market_outcome, BinanceKlineStream, BinanceSymbol};
use pm_oms::strategy::{fair_value, Error as ModelError, Point};
use std::thread::JoinHandle;

type SettlementRead = JoinHandle<Result<Option<Payout>>>;

fn binance_symbol(series: Series) -> BinanceSymbol {
    match series {
        Series::Btc5 => BinanceSymbol::BtcUsdt,
        Series::Eth5 => BinanceSymbol::EthUsdt,
    }
}

pub(super) struct Workers {
    reference: Option<BinanceKlineStream>,
    settlement: Option<(String, SettlementRead)>,
    cursor: Option<String>,
    next_read_ms: u64,
}

impl Workers {
    pub(super) fn new(profile: Profile, series: &[Series]) -> Result<Self> {
        let reference = if matches!(profile, Profile::DualMm | Profile::Wvm) {
            Some(BinanceKlineStream::start(series.contains(&Series::Eth5))?)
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

    pub(super) fn reference_candle_ms(&self, series: Series, at: u64) -> Option<u64> {
        self.reference
            .as_ref()?
            .with_fresh_history(binance_symbol(series), at, |history| {
                history.spot().back().map(|point| point.at_ms)
            })?
    }

    pub(super) fn fair(
        &self,
        series: Series,
        start: u64,
        at: u64,
    ) -> std::result::Result<FairValue, &'static str> {
        self.reference
            .as_ref()
            .ok_or("reference_history_not_ready")?
            .with_fresh_history(binance_symbol(series), at, |history| {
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
                    &points(history.spot()),
                    &points(history.twap()),
                    start,
                    300,
                    at,
                )
                .map(|model| FairValue {
                    probability_ppt: model.probability_ppt,
                    reference_prices: Some((model.reference_micros, model.spot_micros)),
                })
                .map_err(|error| match error {
                    ModelError::Reference => "opening_reference_missing",
                    ModelError::Spot => "spot_unavailable",
                    ModelError::SigmaSamples => "volatility_history_not_ready",
                    ModelError::SigmaGap | ModelError::SigmaStale => "volatility_history_gap",
                    ModelError::ZeroVolatility => "zero_volatility",
                    ModelError::IntegralCoverage => "settlement_history_gap",
                    _ => "fair_value_invalid",
                })
            })
            .ok_or("reference_history_not_ready")?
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
