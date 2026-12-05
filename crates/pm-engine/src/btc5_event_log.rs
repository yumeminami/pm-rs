//! Report committed live events off the account owner thread.
use super::*;
use crate::{executions::ExecutionDecision, strategy_runtime::config::Leg};
use pm_oms::OrderState;
use std::{
    io::{self, Write},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc,
    },
};

pub(super) struct Log {
    output: SyncSender<(u64, Event)>,
    dropped: Arc<AtomicU64>,
}

#[derive(Clone, Copy)]
pub(super) struct OrderView {
    state: OrderState,
    id: u64,
    leg: Option<Leg>,
    post_only: bool,
    price_pips: u32,
    quantity_micros: i64,
    matched_micros: i64,
    executed_micros: i64,
}
#[derive(Clone, Copy)]
enum Event {
    Window {
        start: u64,
        index: u64,
    },
    Order {
        label: &'static str,
        row: OrderView,
        status: u16,
    },
    Match {
        row: OrderView,
    },
    Fill {
        row: OrderView,
        delta: i64,
        cost: i64,
        cash_fee: i64,
        share_fee: i64,
    },
}
impl Log {
    pub(super) fn start() -> Result<Self> {
        let (output, incoming) = mpsc::sync_channel::<(u64, Event)>(256);
        let dropped = Arc::new(AtomicU64::new(0));
        let losses = Arc::clone(&dropped);
        std::thread::Builder::new()
            .name("btc5-event-log".into())
            .spawn(move || {
                for (timestamp, event) in incoming {
                    let mut stderr = io::stderr().lock();
                    let missed = losses.swap(0, Ordering::Relaxed);
                    if missed > 0
                        && writeln!(stderr, "BTC5 LOG | skipped {missed} display events").is_err()
                    {
                        break;
                    }
                    if writeln!(
                        stderr,
                        "{}+08:00 BTC5 {}",
                        local_time(timestamp),
                        event.line()
                    )
                    .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self { output, dropped })
    }
    fn emit(&self, event: Event) {
        if let Ok(now) = transport::timestamp() {
            if self.output.try_send((now, event)).is_err() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    pub(super) fn window(&self, start: u64, index: u64) {
        self.emit(Event::Window { start, index });
    }
}

impl Engine {
    pub(super) fn btc5_log_order(&self, id: u64) -> Option<OrderView> {
        self.btc5_pilot.as_ref()?.event_log.as_ref()?;
        let order = self
            .account
            .execution
            .orders()
            .get(&id)
            .filter(|o| !o.unsigned)?;
        Some(OrderView {
            id,
            state: order.state(),
            leg: self
                .account
                .automation
                .as_ref()
                .and_then(|s| s.planned_leg(id)),
            post_only: order.input.post_only,
            price_pips: order.intent.price().pips(),
            quantity_micros: order.intent.signed_shares().micros(),
            matched_micros: order.matched(),
            executed_micros: order.executed().gross,
        })
    }
    pub(super) fn btc5_log_reply(&self, before: Option<OrderView>, reply: &Reply) {
        let Some(row) = self.btc5_log_order(reply.id) else {
            return;
        };
        let previous = before.map(|o| o.state);
        let posting = reply.method == "POST";
        let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) else {
            return;
        };
        if let Some(label) = order_label(previous, row.state, posting) {
            log.emit(Event::Order {
                label,
                row,
                status: reply.status,
            });
        }
        if row.matched_micros > before.map_or(0, |order| order.matched_micros) {
            log.emit(Event::Match { row });
        }
    }
    pub(super) fn btc5_log_cancel(&self, id: u64) {
        if let Some(row) = self.btc5_log_order(id) {
            if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
                log.emit(Event::Order {
                    label: "CANCEL",
                    row,
                    status: 0,
                });
            }
        }
    }
    pub(super) fn btc5_log_fill(&self, before: Option<OrderView>, decision: &ExecutionDecision) {
        let Some(row) = self.btc5_log_order(decision.input.id) else {
            return;
        };
        let delta = row
            .executed_micros
            .saturating_sub(before.map_or(0, |o| o.executed_micros));
        if delta != 0 {
            if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
                log.emit(Event::Fill {
                    row,
                    delta,
                    cost: decision.input.collateral_micros,
                    cash_fee: decision.input.cash_fee_micros,
                    share_fee: decision.input.share_fee_micros,
                });
            }
        }
    }
}
fn order_label(
    previous: Option<OrderState>,
    current: OrderState,
    posting: bool,
) -> Option<&'static str> {
    use OrderState::*;
    if previous == Some(current) && !posting {
        return None;
    }
    Some(match current {
        Ack | Live | PartiallyFilled if posting => "ORDER",
        Rejected => "REJECT",
        Canceled | CancelInFlight | CancelUnknown => "CANCEL",
        Unknown | UnknownHeld => "PENDING",
        _ => "STATE",
    })
}
impl Event {
    fn line(self) -> String {
        match self {
            Self::Window { start, index } => format!(
                "WINDOW  {index}/12 | {} – {}",
                local_time(start),
                local_time(start.saturating_add(300))
            ),
            Self::Order { label, row, status } => {
                let http = if status == 0 {
                    String::new()
                } else {
                    format!(" | HTTP {status}")
                };
                format!(
                    "{label:<7} {} | {} sh @ {}.{:02}¢ | {:?}{http}",
                    row.label(),
                    shares(row.quantity_micros),
                    row.price_pips / 100,
                    row.price_pips % 100,
                    row.state
                )
            }
            Self::Fill {
                row,
                delta,
                cost,
                cash_fee,
                share_fee,
            } => {
                if delta < 0 {
                    format!("ADJUST  {} | {} sh", row.label(), shares(delta))
                } else {
                    format!(
                        "FILL    {} | {} sh | cost ${} | fee ${} / {} sh",
                        row.label(),
                        shares(delta),
                        shares(cost),
                        shares(cash_fee),
                        shares(share_fee)
                    )
                }
            }
            Self::Match { row } => format!(
                "MATCH   {} | CLOB {} / {} sh",
                row.label(),
                shares(row.matched_micros),
                shares(row.quantity_micros)
            ),
        }
    }
}
impl OrderView {
    fn label(self) -> String {
        let side = match self.leg {
            Some(Leg::Up) => "UP",
            Some(Leg::Down) => "DOWN",
            None => "?",
        };
        let role = if self.post_only { "MAKER" } else { "LIMIT" };
        format!("#{} BUY {side} {role}", self.id)
    }
}
fn shares(n: i64) -> String {
    let magnitude = n.unsigned_abs();
    format!(
        "{}{}.{:06}",
        if n < 0 { "-" } else { "" },
        magnitude / 1_000_000,
        magnitude % 1_000_000
    )
}
fn local_time(timestamp: u64) -> String {
    let day = timestamp.saturating_add(28_800) % 86_400;
    format!("{:02}:{:02}:{:02}", day / 3600, day / 60 % 60, day % 60)
}

#[test]
fn unchanged_polls_do_not_reprint_orders_and_unknown_posts_stay_pending() {
    use OrderState::*;
    assert_eq!(order_label(Some(Live), Live, false), None);
    assert_eq!(order_label(Some(Unknown), Ack, true), Some("ORDER"));
    assert_eq!(order_label(Some(Unknown), Unknown, true), Some("PENDING"));
    assert_eq!(
        order_label(Some(CancelInFlight), Canceled, false),
        Some("CANCEL")
    );
}
