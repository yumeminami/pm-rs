//! Read-only journal view for an existing BTC5 owner. Output I/O stays in the observer.
use super::{now, Action, Request, Result};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, thread, time::Duration};

const WINDOW_SECONDS: u64 = 300;
const RUN_SECONDS: u64 = 3_600;
const INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
enum State {
    Unknown,
    UnknownHeld,
    Ack,
    Live,
    PartiallyFilled,
    Matched,
    Canceled,
    CancelInFlight,
    CancelUnknown,
    Released,
    Rejected,
}
impl State {
    fn open(self) -> bool {
        matches!(
            self,
            Self::Ack
                | Self::Live
                | Self::PartiallyFilled
                | Self::CancelInFlight
                | Self::CancelUnknown
        )
    }
    fn label(self) -> &'static str {
        match self {
            Self::Ack | Self::Live => "ORDER",
            Self::Canceled | Self::CancelInFlight | Self::CancelUnknown => "CANCEL",
            Self::Rejected => "REJECT",
            Self::Matched | Self::PartiallyFilled | Self::Released => "STATE",
            Self::Unknown | Self::UnknownHeld => "PENDING",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Order {
    id: u64,
    state: State,
    held: i64,
    executed_micros: i64,
    needs_reconcile: bool,
    #[serde(default)]
    unsigned: bool,
    #[serde(default)]
    post_only: bool,
}
#[derive(Deserialize)]
struct View {
    alarm: bool,
    available_cash_micros: i64,
    orders: Vec<Order>,
    runtime: Runtime,
    #[serde(default)]
    automation: Value,
    #[serde(default)]
    btc5_native_order_events: bool,
    strategy_stream: Value,
    maintenance: Value,
}
#[derive(Deserialize)]
struct Runtime {
    paused: bool,
    cancel_all: bool,
}
#[derive(Default)]
struct Watch {
    trades: BTreeMap<u64, Order>,
    window: Option<u64>,
    initialized: bool,
}

impl Watch {
    fn sample(&mut self, at: u64, view: View, mut log: impl FnMut(&str, String)) -> Result<()> {
        let cycle = &view.strategy_stream;
        let start = cycle
            .pointer("/cycle/policy/btc5_trial_start_s")
            .and_then(Value::as_u64)
            .filter(|start| *start > 0 && start.is_multiple_of(WINDOW_SECONDS))
            .ok_or("control socket is not a bounded BTC5 pilot")?;
        let end = start
            .checked_add(RUN_SECONDS)
            .ok_or("BTC5 watch schedule overflow")?;
        let window = at.saturating_sub(at % WINDOW_SECONDS);
        let in_window = (start..end).contains(&window);
        if !view.btc5_native_order_events && in_window && self.window != Some(window) {
            self.window = Some(window);
            let number = window.saturating_sub(start) / WINDOW_SECONDS;
            log(
                "WINDOW",
                format!(
                    "{}/12 | {} – {}",
                    number.saturating_add(1),
                    beijing(window),
                    beijing(window.saturating_add(WINDOW_SECONDS))
                ),
            );
        }
        let (mode, remaining) = if view.runtime.cancel_all || at >= end {
            ("DRAIN", 0)
        } else if at < start {
            ("WAIT", start.saturating_sub(at))
        } else if view.runtime.paused {
            ("PAUSE", end.saturating_sub(at))
        } else {
            ("LIVE", end.saturating_sub(at))
        };
        let open = view
            .orders
            .iter()
            .filter(|o| !o.unsigned && o.state.open())
            .count();
        let pending = view
            .orders
            .iter()
            .filter(|o| {
                !o.unsigned
                    && (o.needs_reconcile || matches!(o.state, State::Unknown | State::UnknownHeld))
            })
            .count();
        let local = view
            .orders
            .iter()
            .filter(|o| o.unsigned && o.state == State::Canceled)
            .count();
        let cash = if view.alarm {
            "HELD".into()
        } else {
            format!("${}", fixed(view.available_cash_micros, 2))
        };
        let reason = reason(cycle, &view.maintenance, &view.automation);
        log("STATUS", format!(
            "{mode} {:02}:{:02} | CASH {cash} | OPEN {open} | PENDING {pending} | LOCAL CANCEL {local} | {reason}",
            remaining / 60, remaining % 60,
        ));
        if view.btc5_native_order_events {
            return Ok(());
        }
        for order in view.orders.into_iter().filter(|o| !o.unsigned) {
            let previous = self.trades.get(&order.id);
            let role = if order.post_only {
                "POST ONLY"
            } else {
                "LIMIT"
            };
            if (self.initialized || order.state.open())
                && previous.is_none_or(|old| old.state != order.state)
            {
                log(
                    order.state.label(),
                    format!(
                        "#{} {role} | {:?} | held ${}",
                        order.id,
                        order.state,
                        fixed(order.held, 2)
                    ),
                );
            }
            if self.initialized {
                let delta = order
                    .executed_micros
                    .saturating_sub(previous.map_or(0, |old| old.executed_micros));
                if delta != 0 {
                    let label = if delta > 0 { "FILL" } else { "ADJUST" };
                    log(
                        label,
                        format!(
                            "#{} {role} | {} sh | total {} sh",
                            order.id,
                            fixed(delta, 4),
                            fixed(order.executed_micros, 4)
                        ),
                    );
                }
            }
            self.trades.insert(order.id, order);
        }
        self.initialized = true;
        Ok(())
    }
}

fn reason(cycle: &Value, maintenance: &Value, automation: &Value) -> &'static str {
    let books = cycle.pointer("/current_links").and_then(Value::as_array);
    let feed_fault = books
        .into_iter()
        .flatten()
        .filter_map(|link| link.get("fault").and_then(Value::as_str));
    for fault in feed_fault {
        match fault {
            "stream-backpressure" => return "order book queue full",
            "stream-resnapshot" => return "order book resnapshot",
            _ => {}
        }
    }
    if automation
        .pointer("/decisions/valuations")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("reason").and_then(Value::as_str) == Some("paired_book_coverage")
            })
        })
    {
        return "waiting for both fresh books";
    }
    if maintenance
        .get("scan_coverage_fresh")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return "trade scan refreshing";
    }
    match cycle.get("dispatch_reason").and_then(Value::as_str) {
        Some("placement-dispatched") => "placement dispatched",
        Some("cancellation-dispatched") => "cancel dispatched",
        Some("account-risk-or-policy-held") => "order held by risk",
        Some("production-placement-held" | "readiness-held") => "placement held",
        Some("no-eligible-action") => "no eligible order",
        Some("source-changed-before-prepared") => "book or reference changed before submit",
        Some("waiting-for-both-paired-orders") => "waiting for both order legs",
        _ => "waiting for strategy",
    }
}

fn fixed(value: i64, precision: usize) -> String {
    let magnitude = value.unsigned_abs();
    let fraction = magnitude % 1_000_000;
    let fraction = if precision == 2 {
        fraction / 10_000
    } else {
        fraction / 100
    };
    format!(
        "{}{}.{:0precision$}",
        if value < 0 { "-" } else { "" },
        magnitude / 1_000_000,
        fraction
    )
}
fn beijing(at: u64) -> String {
    let day = at.saturating_add(28_800) % 86_400;
    format!("{:02}:{:02}:{:02}", day / 3600, day / 60 % 60, day % 60)
}

pub(super) fn run(socket: &Path) -> Result<()> {
    let request = Request {
        version: 1,
        session: 0,
        request_id: format!("btc5-watch-{}", std::process::id()),
        action: Action::Info,
    };
    let mut watch = Watch::default();
    let mut unavailable = false;
    while socket.exists() {
        let at = now()?;
        match pm_ctl::call(socket, &request) {
            Ok(response) if response.ok => {
                let snapshot = serde_json::from_value(response.data)?;
                watch.sample(at, snapshot, |event, line| {
                    println!("{}+08:00 BTC5 {:<8} {line}", beijing(at), event);
                })?;
                unavailable = false;
            }
            _ if !unavailable => {
                println!(
                    "{}+08:00 BTC5 STATE    executor status unavailable",
                    beijing(at)
                );
                unavailable = true;
            }
            _ => {}
        }
        thread::sleep(INTERVAL);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[allow(clippy::panic_in_result_fn, reason = "Unit test assertions")]
    fn displays_signed_changes_and_never_calls_local_intents_accepted() -> Result<()> {
        let snapshot = |state, executed| {
            serde_json::from_value(json!({
                "alarm":false,"available_cash_micros":232_955_430,
                "runtime":{"paused":false,"cancel_all":false},
                "strategy_stream":{"cycle":{"policy":{"btc5_trial_start_s":3600}},
                    "current_links":[{"fault":"stream-backpressure"}]},
                "maintenance":{"scan_coverage_fresh":false},
                "orders":[
                    {"id":1,"state":"Canceled","held":0,"executed_micros":0,"needs_reconcile":false,"unsigned":true},
                    {"id":2,"state":state,"held":100_000,"executed_micros":executed,"needs_reconcile":false,"post_only":true}]
            }))
        };
        let mut watch = Watch::default();
        let mut lines = Vec::new();
        watch.sample(3601, snapshot("Live", 0)?, |tag, text| {
            lines.push(format!("{tag} {text}"))
        })?;
        watch.sample(3606, snapshot("Canceled", 750_000)?, |tag, text| {
            lines.push(format!("{tag} {text}"))
        })?;
        watch.sample(3611, snapshot("Canceled", 750_000)?, |tag, text| {
            lines.push(format!("{tag} {text}"))
        })?;
        assert!(lines
            .iter()
            .any(|line| line.contains("LOCAL CANCEL 1 | order book queue full")));
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.starts_with("WINDOW"))
                .count(),
            1
        );
        assert_eq!(
            lines.iter().filter(|line| line.starts_with("FILL")).count(),
            1
        );
        assert!(lines
            .iter()
            .any(|line| line == "FILL #2 POST ONLY | 0.7500 sh | total 0.7500 sh"));
        assert!(lines.iter().any(|line| line.starts_with("CANCEL #2 ")));
        assert!(lines.iter().all(|line| !line.contains("#1 ")));
        Ok(())
    }
}
