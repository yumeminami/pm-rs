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
    last_pair_hold_second: AtomicU64,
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
    Hedge {
        start: u64,
        reason: &'static str,
    },
    Pair {
        ids: [u64; 2],
        stages: automation_service::PairStages,
        total_us: u64,
        reason: Option<&'static str>,
    },
    Unsent {
        id: u64,
        market: u64,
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
        Ok(Self {
            output,
            dropped,
            last_pair_hold_second: AtomicU64::new(u64::MAX),
        })
    }
    fn emit(&self, event: Event) {
        if let Ok(now) = transport::timestamp() {
            self.emit_at(now, event);
        }
    }
    fn emit_at(&self, now: u64, event: Event) {
        if self.output.try_send((now, event)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub(super) fn window(&self, start: u64, index: u64) {
        self.emit(Event::Window { start, index });
    }
    pub(super) fn hedge(&self, start: u64, reason: &'static str) {
        self.emit(Event::Hedge { start, reason });
    }
    pub(super) fn pair(
        &self,
        ids: [u64; 2],
        stages: automation_service::PairStages,
        total_us: u64,
        error: Option<&Error>,
    ) {
        let Ok(now) = transport::timestamp() else {
            return;
        };
        if error.is_some()
            && stages.post_sign_checks_us.is_none()
            && self.last_pair_hold_second.swap(now, Ordering::Relaxed) == now
        {
            return;
        }
        self.emit_at(
            now,
            Event::Pair {
                ids,
                stages,
                total_us,
                reason: error.map(pair_failure_reason),
            },
        );
    }
}

fn pair_failure_reason(error: &Error) -> &'static str {
    // Report static reasons and error classes only. A venue or I/O error can
    // contain response bodies, credentials or request-specific paths.
    match error {
        Error::Invalid(reason) => reason,
        Error::Stop(_) => "stop",
        Error::Io(_) => "io",
        Error::Json(_) => "json",
        Error::Journal(_) | Error::Segments(_) | Error::Open(_) => "journal",
        Error::Types(_) => "order_types",
        Error::Sign(_) => "signing",
        Error::Settlement(_) | Error::Portfolio(_) => "accounting",
        Error::Venue(_) => "venue",
        Error::Feeds(_) => "feeds",
    }
}

impl Engine {
    pub(super) fn btc5_log_abandoned_plans(
        &self,
        record: &crate::automation::Record,
        next: &Account,
    ) {
        let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) else {
            return;
        };
        use crate::strategy_runtime::Op;
        for step in &record.decisions.steps {
            for operation in &step.operations {
                let Op::Cancel { id, .. } = *operation else {
                    continue;
                };
                if self
                    .account
                    .execution
                    .orders()
                    .get(&id)
                    .is_some_and(|order| order.unsigned && !order.terminal())
                    && next.execution.orders().get(&id).is_some_and(|order| {
                        order.unsigned && order.state() == OrderState::Canceled
                    })
                {
                    log.emit(Event::Unsent {
                        id,
                        market: step.market,
                    });
                }
            }
        }
    }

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
                "WINDOW  {index}/{} | {} – {}",
                super::btc5_pilot_start::WINDOW_COUNT,
                local_time(start),
                local_time(start.saturating_add(300))
            ),
            Self::Hedge { start, reason } => format!("HEDGE  | window={start} | {reason}"),
            Self::Pair {
                ids: [up, down],
                stages,
                total_us,
                reason,
            } => {
                let status = if reason.is_some() {
                    "interrupted"
                } else {
                    "finished"
                };
                let reason = reason.unwrap_or("-");
                let print =
                    |value: Option<u64>| value.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
                let http = stages
                    .statuses
                    .map(|[up, down]| format!("{up}/{down}"))
                    .unwrap_or_else(|| "-".into());
                format!(
                    "PAIR    #{up}/#{down} {status} | reason={reason} | plan_age_ms={} | precheck/sign/recheck/journal/post/http/replies us={}/{}/{}/{}/{}/{}/{} | total_us={total_us} | HTTP {http}",
                    print(stages.plan_age_at_sign_ms), print(stages.prechecks_us), print(stages.signing_us),
                    print(stages.post_sign_checks_us), print(stages.journal_and_permits_us),
                    print(stages.post_us), print(stages.http_us), print(stages.replies_us),
                )
            }
            Self::Unsent { id, market } => {
                format!("UNSENT  #{id} | market={market} | local_plan_canceled")
            }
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

#[test]
fn pair_timing_leaves_unreached_stages_blank() {
    let line = Event::Pair {
        ids: [17, 18],
        stages: automation_service::PairStages {
            plan_age_at_sign_ms: Some(280),
            prechecks_us: Some(20),
            signing_us: Some(62),
            ..Default::default()
        },
        total_us: 105,
        reason: Some(pair_failure_reason(&Error::Invalid(
            "automation live links held",
        ))),
    }
    .line();
    assert!(line.contains("#17/#18 interrupted"));
    assert!(line.contains("reason=automation live links held"));
    assert!(line.contains("plan_age_ms=280"));
    assert!(line.contains("us=20/62/-/-/-/-/-"));
    assert!(line.ends_with("total_us=105 | HTTP -"));
}

#[test]
fn pair_timing_does_not_include_error_payloads() {
    let error = Error::Io(io::Error::other("untrusted path or response"));
    assert_eq!(pair_failure_reason(&error), "io");
}
