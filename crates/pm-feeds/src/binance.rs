//! Closed one-second BTCUSDT and ETHUSDT klines and causal 60-close means.
use crate::{http, require, Error, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::VecDeque;

const HISTORY: usize = 3600;
const WINDOW: usize = 60;
const MAX_BATCH: usize = 1000;

#[derive(Clone, Copy, Debug)]
pub enum BinanceSymbol {
    BtcUsdt,
    EthUsdt,
}

impl BinanceSymbol {
    pub fn name(self) -> &'static str {
        match self {
            Self::BtcUsdt => "BTCUSDT",
            Self::EthUsdt => "ETHUSDT",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct BinancePoint {
    pub at_ms: u64,
    pub price_micros: i64,
}

#[derive(Clone)]
pub struct BinanceHistory {
    symbol: BinanceSymbol,
    origin: Option<String>,
    spot: VecDeque<BinancePoint>,
    twap: VecDeque<BinancePoint>,
}

impl BinanceHistory {
    pub fn new(symbol: BinanceSymbol) -> Self {
        Self {
            symbol,
            origin: None,
            spot: VecDeque::new(),
            twap: VecDeque::new(),
        }
    }

    pub fn with_origin(symbol: BinanceSymbol, origin: &str) -> Result<Self> {
        http::Endpoint::binance_origin(origin)?;
        Ok(Self {
            origin: Some(origin.into()),
            ..Self::new(symbol)
        })
    }

    pub fn probe(origin: &str) -> Result<u16> {
        Ok(http::fetch_path_bounded(
            &http::Endpoint::binance_origin(origin)?,
            "/api/v3/ping",
            None,
            8192,
        )?
        .status)
    }

    /// Backfill on the first poll, then request overlap for late closed candles.
    pub fn refresh(&mut self, now_ms: u64) -> Result<usize> {
        let cutoff = now_ms
            .saturating_sub(now_ms.checked_rem(1000).unwrap_or_default())
            .saturating_sub(1);
        require(cutoff > 0, "Binance close cutoff")?;
        let last = self.spot.back().map_or(0, |point| point.at_ms);
        let limit = cutoff
            .saturating_sub(last)
            .checked_div(1000)
            .unwrap_or_default()
            .saturating_add(1)
            .clamp(3, 1000);
        let reply = http::fetch_path_bounded(
            &match &self.origin {
                Some(origin) => http::Endpoint::binance_origin(origin)?,
                None => http::Endpoint::binance()?,
            },
            &format!(
                "/api/v3/klines?symbol={}&interval=1s&endTime={cutoff}&limit={limit}",
                self.symbol.name()
            ),
            None,
            262_144,
        )?;
        require(reply.status == 200, "Binance kline HTTP status")?;
        self.ingest(&reply.body, cutoff)
    }

    pub fn ingest(&mut self, body: &[u8], cutoff: u64) -> Result<usize> {
        require(body.len() <= 262_144, "Binance kline reply bound")?;
        let rows: Vec<Vec<Value>> =
            serde_json::from_slice(body).map_err(|_| Error::Field("Binance kline schema"))?;
        require(rows.len() <= MAX_BATCH, "Binance kline count")?;
        let mut last = self.spot.back().map_or(0, |point| point.at_ms);
        let mut accepted = Vec::new();
        for row in rows {
            let [open, _, _, _, close, _, time, ..] = row.as_slice() else {
                return Err(Error::Field("Binance kline row"));
            };
            let time = time.as_u64().ok_or(Error::Field("Binance close time"))?;
            if time <= last || time > cutoff {
                continue;
            }
            let open = open.as_u64().ok_or(Error::Field("Binance open time"))?;
            require(
                open.is_multiple_of(1000) && open.checked_add(999) == Some(time),
                "Binance kline interval",
            )?;
            let price_micros =
                crate::reference_micros(close.as_str().ok_or(Error::Field("Binance close price"))?)
                    .map_err(|_| Error::Field("Binance close price"))?;
            accepted.push(BinancePoint {
                at_ms: time,
                price_micros,
            });
            last = time;
        }
        for point in &accepted {
            if self.spot.len() == HISTORY {
                self.spot.pop_front();
            }
            self.spot.push_back(*point);
            if self.spot.len() >= WINDOW {
                let mut recent = self.spot.iter().rev().take(WINDOW);
                let average = self
                    .spot
                    .iter()
                    .rev()
                    .nth(59)
                    .filter(|first| point.at_ms.saturating_sub(first.at_ms) == 59_000)
                    .map(|_| {
                        recent
                            .try_fold(0i64, |sum, point| sum.checked_add(point.price_micros))
                            .and_then(|sum| sum.checked_div(60))
                    });
                if let Some(average) = average {
                    let average = average.ok_or(Error::Field("Binance TWAP overflow"))?;
                    if self.twap.len() == HISTORY {
                        self.twap.pop_front();
                    }
                    self.twap.push_back(BinancePoint {
                        at_ms: point.at_ms,
                        price_micros: average,
                    });
                }
            }
        }
        Ok(accepted.len())
    }

    pub fn spot(&self) -> &VecDeque<BinancePoint> {
        &self.spot
    }
    pub fn twap(&self) -> &VecDeque<BinancePoint> {
        &self.twap
    }

    /// Confirm the five-second move and the side of the 60 pre-window closes.
    /// The caller supplies only data already received as of the decision.
    /// Missing exact closes return `None`; they are never forward-filled.
    pub fn confirms_opening_momentum(
        &self,
        window_start_ms: u64,
        decision_at_ms: u64,
        up: bool,
    ) -> Option<bool> {
        if !window_start_ms.is_multiple_of(1000) || decision_at_ms < window_start_ms {
            return None;
        }
        let second = decision_at_ms - decision_at_ms % 1000;
        // Keep one full second of receipt allowance after the candle closes.
        let latest_at = second.checked_sub(1001)?;
        let prior_at = latest_at.checked_sub(5000)?;
        let close_at = |at| {
            let index = self
                .spot
                .binary_search_by_key(&at, |point| point.at_ms)
                .ok()?;
            Some(i128::from(self.spot[index].price_micros))
        };
        let latest = close_at(latest_at)?;
        let prior = close_at(prior_at)?;
        let mut opening_sum = 0;
        for seconds in 0..60 {
            let at = window_start_ms.checked_sub(1 + 1000 * seconds)?;
            opening_sum += close_at(at)?;
        }
        let scaled_latest = latest * 60;
        Some(if up {
            latest > prior && scaled_latest >= opening_sum
        } else {
            latest < prior && scaled_latest <= opening_sum
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn candles(seconds: std::ops::Range<u64>) -> Vec<Value> {
        seconds
            .map(|second| {
                let open = second.saturating_mul(1000);
                json!([
                    open,
                    "unused",
                    "unused",
                    "unused",
                    second.to_string(),
                    "unused",
                    open.saturating_add(999)
                ])
            })
            .collect()
    }

    #[test]
    fn history_accepts_the_public_alternate_without_changing_its_default() {
        let symbol = BinanceSymbol::BtcUsdt;
        assert!(BinanceHistory::new(symbol).origin.is_none());
        assert!(BinanceHistory::with_origin(symbol, "https://data-api.binance.vision").is_ok());
        assert!(BinanceHistory::with_origin(symbol, "http://127.0.0.1:3000").is_ok());
        assert!(BinanceHistory::with_origin(symbol, "https://other.example").is_err());
    }

    #[test]
    fn only_closed_contiguous_candles_advance_the_rolling_reference() {
        let mut feed = BinanceHistory::new(BinanceSymbol::BtcUsdt);
        let batch = |range| serde_json::to_vec(&candles(range)).unwrap();
        assert_eq!(feed.ingest(&batch(1..62), 60_999).unwrap(), 60);
        assert_eq!(feed.spot().back().unwrap().at_ms, 60_999);
        assert_eq!(feed.twap().back().unwrap().price_micros, 30_500_000);
        assert_eq!(feed.ingest(&batch(59..62), 61_999).unwrap(), 1);
        assert_eq!(feed.twap().back().unwrap().price_micros, 31_500_000);
        assert_eq!(feed.ingest(&batch(63..123), 122_999).unwrap(), 60);
        assert_eq!(feed.twap().len(), 3);
        assert_eq!(feed.twap().back().unwrap().price_micros, 92_500_000);
    }

    #[test]
    fn malformed_close_time_cannot_commit_a_partial_batch() {
        let mut feed = BinanceHistory::new(BinanceSymbol::EthUsdt);
        let mut batch = candles(1..2);
        batch.push(json!([2_000, 0, 0, 0, "1.00", 0, 3_999]));
        assert!(feed
            .ingest(&serde_json::to_vec(&batch).unwrap(), 5_000)
            .is_err());
        assert!(feed.spot().is_empty());
    }

    #[test]
    fn opening_confirmation_uses_exact_closes_and_ignores_later_ones() {
        let mut feed = BinanceHistory::new(BinanceSymbol::BtcUsdt);
        let mut rows = candles(1..85);
        // At 76.900s, use candle open 74s, not the much newer data in this batch.
        rows[74][4] = json!("0.50");
        let body = serde_json::to_vec(&rows).unwrap();
        feed.ingest(&body, 84_999).unwrap();
        assert_eq!(
            feed.confirms_opening_momentum(61_000, 76_900, true),
            Some(true)
        );
        assert_eq!(
            feed.confirms_opening_momentum(61_000, 77_000, true),
            Some(false)
        );
        assert_eq!(
            feed.confirms_opening_momentum(61_000, 77_000, false),
            Some(true)
        );
        rows.remove(6);
        let mut gap = BinanceHistory::new(BinanceSymbol::BtcUsdt);
        gap.ingest(&serde_json::to_vec(&rows).unwrap(), 84_999)
            .unwrap();
        assert_eq!(gap.confirms_opening_momentum(61_000, 76_900, true), None);
    }
}
