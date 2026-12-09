//! Readable systemd diagnostics. The durable order journal remains authoritative.
use super::{signals::MmDecision, Event, Input, Market, Owner, Series, Snapshot};
use crate::Result;
use pm_feeds::ManagerBook;
use serde_json::Value;
use std::{
    io::{self, Write},
    sync::mpsc::{self, SyncSender},
};

pub(super) struct Log {
    output: Option<SyncSender<String>>,
    dropped: u64,
    btc_decision: Option<(u64, u64)>,
    eth_decision: Option<(u64, u64)>,
}

impl Log {
    pub(super) fn new(enabled: bool) -> Result<Self> {
        let output = if enabled {
            let (write, read) = mpsc::sync_channel::<String>(512);
            std::thread::Builder::new()
                .name("paper-journal-log".into())
                .spawn(move || {
                    for line in read {
                        if writeln!(io::stderr().lock(), "{line}").is_err() {
                            break;
                        }
                    }
                })?;
            Some(write)
        } else {
            None
        };
        Ok(Self {
            output,
            dropped: 0,
            btc_decision: None,
            eth_decision: None,
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.output.is_some()
    }

    pub(super) fn decision(
        &mut self,
        owner: &Owner,
        at: u64,
        market: (Series, u64),
        snapshot: Option<&Snapshot>,
        decision: &MmDecision,
    ) {
        let (series, window) = market;
        let last = match series {
            Series::Btc5 => &mut self.btc_decision,
            Series::Eth5 => &mut self.eth_decision,
        };
        if last.is_some_and(|(start, stamp)| start == window && at.saturating_sub(stamp) < 5_000) {
            return;
        }
        *last = Some((window, at));
        let up = book_top(snapshot.and_then(|snapshot| snapshot.up.as_ref()));
        let down = book_top(snapshot.and_then(|snapshot| snapshot.down.as_ref()));
        let probability_cents = |ppt: Option<i64>| {
            ppt.and_then(|value| value.unsigned_abs().checked_div(100_000_000))
                .map_or_else(|| "-".into(), price_cents)
        };
        let fair = probability_cents(decision.fair.map(|value| value.probability_ppt));
        let model = probability_cents(decision.model_ppt);
        let reference = decision
            .fair
            .and_then(|fair| fair.reference_prices)
            .map_or_else(
                || "ref - | spot -".into(),
                |(reference, spot)| format!("ref ${} | spot ${}", money(reference), money(spot)),
            );
        let result = if let Some(reason) = decision.hold {
            format!("hold {reason}")
        } else {
            let lanes = |up: Option<&str>, down: Option<&str>| {
                format!("Up {} / Down {}", up.unwrap_or("-"), down.unwrap_or("-"))
            };
            let maker = lanes(decision.maker_up, decision.maker_down);
            if decision.taker_up.is_some() || decision.taker_down.is_some() {
                format!(
                    "Maker {maker} | Taker {}",
                    lanes(decision.taker_up, decision.taker_down)
                )
            } else {
                format!("Maker {maker}")
            }
        };
        self.send(
            owner,
            at,
            "DECISION",
            &format!(
                "{} | Bid/Ask Up {up} Down {down} | FV Up {fair} | Model Up {model} | {reference} | {result}",
                window_name(series, window)
            ),
        );
    }

    fn send(&mut self, owner: &Owner, at: u64, event: &str, details: &str) {
        let line = format!(
            "{} PAPER {:<8} {event:<8} {details}",
            beijing_time(at),
            owner.state.profile.name()
        );
        if self
            .output
            .as_ref()
            .is_some_and(|write| write.try_send(line).is_err())
        {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    pub(super) fn event(&mut self, owner: &Owner, event: &Event, result: &Value) {
        let status = result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let at = event.time();
        match event {
            Event::Market { market, .. } if status == "market_registered" => {
                self.send(owner, at, "WINDOW", &market_name(market));
            }
            Event::Settlement {
                condition_id,
                payout,
                ..
            } if status == "settled" => {
                if let Some(row) = owner.state.windows.get(condition_id) {
                    let net = result
                        .get("net_pnl_micros")
                        .and_then(Value::as_i64)
                        .unwrap_or_default();
                    let paid = result
                        .get("payout_micros")
                        .and_then(Value::as_i64)
                        .unwrap_or_default();
                    self.send(
                        owner,
                        at,
                        "SETTLED",
                        &format!(
                            "{} | winner {:?} | net ${} | payout ${}",
                            market_name(&row.market),
                            payout.winner,
                            money(net),
                            money(paid)
                        ),
                    );
                }
            }
            Event::Execution { point, .. } => {
                let Some(order) = owner.state.account.orders().get(&point.id) else {
                    return;
                };
                let intent = order.core().risk().intent();
                let Some((condition, outcome)) = owner.state.instruments.get(&intent.instrument())
                else {
                    return;
                };
                let Some(row) = owner.state.windows.get(condition) else {
                    return;
                };
                let role = if order.simulator.uses_depth() {
                    "TAKER"
                } else {
                    "MAKER"
                };
                let price = compact(intent.price().pips().into(), 100, 2);
                let lots = compact(intent.signed_shares().micros().unsigned_abs(), 1_000_000, 6);
                let order_ref = format!(
                    "{} | #{} {:?} {role}",
                    market_name(&row.market),
                    point.id,
                    outcome
                );
                if matches!(point.input, Input::Order { .. }) {
                    self.send(
                        owner,
                        at,
                        if status == "pending" {
                            "ORDER"
                        } else {
                            "REJECT"
                        },
                        &format!(
                            "{order_ref} | {:?} {lots} @ {price}¢ | {status}",
                            intent.side()
                        ),
                    );
                } else if status != "pending" && status != "already_terminal" {
                    let wait = fixed(at.saturating_sub(order.submitted_ms), 1_000, 3);
                    if let Some(fill) = result.get("filled_micros").and_then(Value::as_u64) {
                        let fill_price = result
                            .get("price_pips")
                            .and_then(Value::as_u64)
                            .unwrap_or_default();
                        let fee = result
                            .get("fee_micros")
                            .and_then(Value::as_u64)
                            .unwrap_or_default();
                        let (label, remainder) = if status == "filled" {
                            ("FILL", "")
                        } else {
                            ("PARTIAL", " | rest closed")
                        };
                        self.send(
                            owner,
                            at,
                            label,
                            &format!(
                                "{order_ref} | {}/{lots} @ {}¢ | fee ${} | wait {wait}s{remainder}",
                                compact(fill, 1_000_000, 6),
                                compact(fill_price, 100, 2),
                                compact(fee, 1_000_000, 6)
                            ),
                        );
                    } else {
                        let reason = match status {
                            "AwayFromBid" => "away_from_bid",
                            "ZeroFill" => "zero_fill",
                            "Refused" => "refused",
                            "Expired" => "expired",
                            other => other,
                        };
                        self.send(
                            owner,
                            at,
                            "DONE",
                            &format!("{order_ref} | 0/{lots} @ {price}¢ | {reason} | wait {wait}s"),
                        );
                    }
                }
            }
            _ => (),
        }
    }

    pub(super) fn heartbeat(&mut self, owner: &Owner, at: u64, revision: Option<u64>, errors: u64) {
        let pending = owner
            .state
            .account
            .orders()
            .values()
            .filter(|order| !order.terminal())
            .count();
        self.send(
            owner,
            at,
            "STATUS",
            &format!(
                "pending {pending} | seq {} | feed rev {} | feed errors {errors} | dropped logs {}",
                owner.sequence,
                revision.map_or_else(|| "-".into(), |rev| rev.to_string()),
                self.dropped
            ),
        );
    }
}

fn market_name(market: &Market) -> String {
    window_name(market.series, market.start_s)
}

fn window_name(series: Series, start_s: u64) -> String {
    let series = match series {
        Series::Btc5 => "BTC5",
        Series::Eth5 => "ETH5",
    };
    let (hour, min, _, _) = local_time(start_s.saturating_mul(1_000));
    format!("{series} {hour:02}:{min:02}")
}

fn price_cents(pips: u64) -> String {
    format!("{}¢", compact(pips, 100, 2))
}

fn book_top(book: Option<&ManagerBook>) -> String {
    let price =
        |pips: Option<u32>| pips.map_or_else(|| "-".into(), |pips| price_cents(pips.into()));
    format!(
        "{}/{}",
        price(book.and_then(|book| book.bid_pips)),
        price(book.and_then(|book| book.ask_pips))
    )
}

fn fixed(value: u64, divisor: u64, width: usize) -> String {
    let whole = value.checked_div(divisor).unwrap_or_default();
    let fraction = value.checked_rem(divisor).unwrap_or_default();
    format!("{whole}.{fraction:0width$}")
}

fn compact(value: u64, divisor: u64, width: usize) -> String {
    fixed(value, divisor, width)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

fn money(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let cents = micros
        .unsigned_abs()
        .saturating_add(5_000)
        .checked_div(10_000)
        .unwrap_or_default();
    format!("{sign}{}", fixed(cents, 100, 2))
}

fn beijing_time(at: u64) -> String {
    let beijing_ns = (i128::from(at) + 28_800_000) * 1_000_000;
    let Ok(local) = time::OffsetDateTime::from_unix_timestamp_nanos(beijing_ns) else {
        return format!("unix_ms={at}");
    };
    format!(
        "{}T{:02}:{:02}:{:02}.{:03}+08:00",
        local.date(),
        local.hour(),
        local.minute(),
        local.second(),
        local.millisecond()
    )
}

#[test]
fn log_timestamp_includes_the_beijing_calendar_date() {
    const MIDNIGHT: u64 = 1796745600000;
    assert_eq!(beijing_time(MIDNIGHT - 1), "2026-12-08T23:59:59.999+08:00");
    assert_eq!(beijing_time(MIDNIGHT), "2026-12-09T00:00:00.000+08:00");
}

fn local_time(at: u64) -> (u64, u64, u64, u64) {
    let local = at.saturating_add(28_800_000);
    let ms = local.checked_rem(1_000).unwrap_or_default();
    let sec = local
        .checked_div(1_000)
        .unwrap_or_default()
        .checked_rem(60)
        .unwrap_or_default();
    let min = local
        .checked_div(60_000)
        .unwrap_or_default()
        .checked_rem(60)
        .unwrap_or_default();
    let hour = local
        .checked_div(3_600_000)
        .unwrap_or_default()
        .checked_rem(24)
        .unwrap_or_default();
    (hour, min, sec, ms)
}
