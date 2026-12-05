//! Readable systemd diagnostics. The durable order journal remains authoritative.
use super::{Event, Input, Market, Owner, Series};
use crate::Result;
use serde_json::Value;
use std::{
    io::{self, Write},
    sync::mpsc::{self, SyncSender},
};

pub(super) struct Log {
    output: Option<SyncSender<String>>,
    dropped: u64,
    last_report_ms: u64,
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
            last_report_ms: 0,
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.output.is_some()
    }

    fn send(&mut self, owner: &Owner, at: u64, event: &str, details: &str) {
        let line = format!(
            "{}+08:00 PAPER {:<8} {event:<8} {details}",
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
        if at.saturating_sub(self.last_report_ms) < 30_000 {
            return;
        }
        self.last_report_ms = at;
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
    let series = match market.series {
        Series::Btc5 => "BTC5",
        Series::Eth5 => "ETH5",
    };
    let (hour, min, _, _) = local_time(market.start_s.saturating_mul(1_000));
    format!("{series} {hour:02}:{min:02}")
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
    let (hour, min, sec, ms) = local_time(at);
    format!("{hour:02}:{min:02}:{sec:02}.{ms:03}")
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
