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
    time::{Duration, Instant},
};

pub(super) struct Log {
    output: SyncSender<(u64, Event)>,
    dropped: Arc<AtomicU64>,
    last_pair_hold_second: AtomicU64,
    started: Instant,
}

#[derive(Clone, Copy)]
pub(super) struct Seen {
    at: Instant,
    unix_ms: Option<u64>,
    mono_us: u64,
    request_us: Option<u64>,
}

#[derive(Clone, Copy)]
struct Applied {
    seen: Seen,
    source: &'static str,
    request_seq: Option<u64>,
    evidence_seq: u64,
    decision_seq: u64,
    apply_us: u64,
}

impl Seen {
    fn applied(
        self,
        source: &'static str,
        request_seq: Option<u64>,
        evidence_seq: u64,
        decision_seq: u64,
    ) -> Applied {
        Applied {
            seen: self,
            source,
            request_seq,
            evidence_seq,
            decision_seq,
            apply_us: micros(self.at.elapsed()),
        }
    }
    fn fields(self) -> String {
        format!(
            "seen_ms={} | seen_mono_us={}",
            optional(self.unix_ms),
            self.mono_us
        )
    }
}
impl Applied {
    fn fields(self) -> String {
        format!(
            "source={} | {} | request_us={} | apply_us={} | request_seq={} | evidence_seq={} | decision_seq={}",
            self.source,
            self.seen.fields(),
            optional(self.seen.request_us),
            self.apply_us,
            optional(self.request_seq),
            self.evidence_seq,
            self.decision_seq,
        )
    }
}
fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}
fn optional(value: Option<u64>) -> String {
    value.map(|v| v.to_string()).unwrap_or_else(|| "-".into())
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
#[derive(Clone, Copy, Default)]
pub(super) struct PlanJournalTiming {
    pub phases: crate::automation::PlanningTiming,
    pub audit_setup: Duration,
    pub audit_snapshot: Duration,
    pub audit_collect: Duration,
    pub audit_backlog: usize,
    pub deferred: bool,
    pub recheck: Duration,
    pub append: Duration,
    pub commit: Duration,
    pub total: Duration,
}

enum Event {
    Window {
        start: u64,
        index: u64,
        total: u64,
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
    ShadowPlan {
        id: u64,
        market: u64,
        decision_ms: u64,
        strategy_sequence: u64,
        book: Option<pm_oms::strategy::Book>,
        planning_us: u64,
        journal: PlanJournalTiming,
        published_ms: Option<u64>,
        leg: Leg,
        taker: bool,
        price_pips: u32,
        quantity_micros: i64,
    },
    WriteAttempt {
        id: u64,
        first_write_ms: u64,
        decision_to_write_ms: Option<u64>,
        book_receipt_to_write_ms: Option<u64>,
    },
    MakerRecheck {
        id: u64,
        age_ms: u64,
        eligible: bool,
    },
    ShadowDispatchHold {
        id: u64,
        reason: &'static str,
    },
    WvmPrepared {
        id: u64,
        prepared_ms: Option<u64>,
        decision_to_prepared_ms: Option<u64>,
        sign_us: u64,
        pre_sign_hit: bool,
        place_started_ms: Option<u64>,
        first_checks_us: u64,
        post_sign_to_wal_us: u64,
        post_sign_checks_us: u64,
        final_gate_us: u64,
        record_setup_us: u64,
        wal_queue_us: u64,
        wal_market_plans: usize,
        wal_pickup_us: u64,
        durable_apply_us: u64,
        checked_depth: Option<(pm_oms::strategy::Book, i64)>,
        sync_us: u64,
        wait_us: u64,
    },
    Unsent {
        id: u64,
        market: u64,
        strategy_sequence: u64,
        reason: String,
        age_ms: Option<u64>,
    },
    Order {
        label: &'static str,
        row: OrderView,
        status: u16,
        applied: Applied,
    },
    CancelCommitted {
        row: OrderView,
        seen: Seen,
        request_seq: u64,
    },
    Match {
        row: OrderView,
        applied: Applied,
    },
    Fill {
        row: OrderView,
        delta: i64,
        cost: i64,
        cash_fee: i64,
        share_fee: i64,
        applied: Applied,
    },
}
impl Log {
    pub(super) fn start(shadow: bool) -> Result<Self> {
        let mode = if shadow { " SHADOW" } else { "" };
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
                        "{}+08:00 BTC5{mode} {}",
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
            started: Instant::now(),
        })
    }
    fn seen(&self, at: Instant, started: Option<Instant>) -> Seen {
        self.seen_wall(
            at,
            started,
            pm_venue::wall_time_ns().ok().map(|ns| ns / 1_000_000),
        )
    }
    fn seen_wall(&self, at: Instant, started: Option<Instant>, unix_ms: Option<u64>) -> Seen {
        Seen {
            at,
            unix_ms,
            mono_us: micros(at.duration_since(self.started)),
            request_us: started.map(|started| micros(at.duration_since(started))),
        }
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
    pub(super) fn window(&self, start: u64, index: u64, total: u64) {
        self.emit(Event::Window {
            start,
            index,
            total,
        });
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
    pub(super) fn btc5_audit_seen(&self, at: Instant, started: Option<Instant>) -> Option<Seen> {
        let log = self.btc5_pilot.as_ref()?.event_log.as_ref()?;
        Some(log.seen(at, started))
    }

    pub(super) fn btc5_audit_seen_wall(
        &self,
        at: Instant,
        started: Instant,
        wall_ms: Option<u64>,
    ) -> Option<Seen> {
        let log = self.btc5_pilot.as_ref()?.event_log.as_ref()?;
        Some(log.seen_wall(at, Some(started), wall_ms))
    }

    pub(super) fn btc5_log_first_write(&self, id: u64, first_write_ms: u64) {
        if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
            let elapsed = |start: Option<u64>| start.and_then(|s| first_write_ms.checked_sub(s));
            log.emit(Event::WriteAttempt {
                id,
                first_write_ms,
                decision_to_write_ms: elapsed(self.account.wvm_plan_at(id)),
                book_receipt_to_write_ms: elapsed(
                    self.account
                        .automation
                        .as_ref()
                        .and_then(|s| s.opportunity_ms(id)),
                ),
            });
        }
    }

    pub(super) fn btc5_log_wvm_prepared(
        &self,
        id: u64,
        stages: wvm_wal::PreparationTiming,
        cached: bool,
        wal: wvm_wal::WalTiming,
        wal_market_plans: usize,
        durable_apply: Duration,
    ) {
        if let Some(log) = self
            .btc5_pilot
            .as_ref()
            .and_then(|pilot| pilot.event_log.as_ref())
        {
            let prepared_ms = pm_venue::wall_time_ns().ok().map(|ns| ns / 1_000_000);
            let decision_ms = self.account.wvm_plan_at(id);
            log.emit(Event::WvmPrepared {
                id,
                prepared_ms,
                decision_to_prepared_ms: prepared_ms
                    .zip(decision_ms)
                    .and_then(|(end, start)| end.checked_sub(start)),
                sign_us: micros(stages.sign),
                place_started_ms: stages.started_ms,
                first_checks_us: micros(stages.first_checks),
                post_sign_to_wal_us: micros(stages.post_sign_to_wal),
                checked_depth: self.account.wvm_prepared_depth(id),
                pre_sign_hit: cached,
                post_sign_checks_us: micros(stages.post_sign_checks),
                final_gate_us: micros(stages.final_gate),
                record_setup_us: micros(
                    stages.post_sign_to_wal - stages.post_sign_checks - stages.final_gate,
                ),
                wal_queue_us: micros(wal.queue),
                wal_market_plans,
                wal_pickup_us: micros(wal.pickup),
                durable_apply_us: micros(durable_apply),
                sync_us: micros(wal.io),
                wait_us: micros(wal.queue + wal.io + wal.pickup),
            });
        }
    }

    pub(super) fn btc5_log_maker_recheck(&self, id: u64, age_ms: u64, eligible: bool) {
        if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
            log.emit(Event::MakerRecheck {
                id,
                age_ms,
                eligible,
            });
        }
    }

    pub(super) fn btc5_log_shadow_dispatch_hold(&self, id: u64, reason: &'static str) {
        if let Some(log) = self
            .btc5_pilot
            .as_ref()
            .filter(|pilot| pilot.is_shadow())
            .and_then(|pilot| pilot.event_log.as_ref())
        {
            log.emit(Event::ShadowDispatchHold { id, reason });
        }
    }

    pub(super) fn btc5_log_abandoned_plans(
        &mut self,
        event: &crate::automation::Event,
        decisions: &crate::strategy_runtime::Decisions,
        next: &Account,
        planning: Duration,
        journal: PlanJournalTiming,
    ) {
        let Some(pilot) = &mut self.btc5_pilot else {
            return;
        };
        let Some(log) = &pilot.event_log else {
            return;
        };
        use crate::strategy_runtime::Op;
        let shadow = pilot.is_shadow();
        for step in &decisions.steps {
            for operation in &step.operations {
                if let Op::Place { spec } = operation {
                    if shadow {
                        pilot.shadow_plans.insert(spec.id, spec.market);
                        log.emit(Event::ShadowPlan {
                            id: spec.id,
                            market: spec.market,
                            decision_ms: event.at_ms,
                            strategy_sequence: event.sequence,
                            book: next
                                .automation
                                .as_ref()
                                .and_then(|state| state.observed_book(spec.market, step.leg)),
                            planning_us: micros(planning),
                            journal,
                            published_ms: pm_venue::wall_time_ns().ok().map(|ns| ns / 1_000_000),
                            leg: step.leg,
                            taker: step.taker,
                            price_pips: spec.price_pips,
                            quantity_micros: spec.qty_micros,
                        });
                    }
                }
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
                    pilot.shadow_plans.remove(&id);
                    log.emit(Event::Unsent {
                        id,
                        market: step.market,
                        strategy_sequence: event.sequence,
                        reason: step.reason.clone(),
                        age_ms: self.account.wvm_plan_at(id).and_then(|t| {
                            pm_venue::wall_time_ns()
                                .ok()
                                .and_then(|ns| (ns / 1_000_000).checked_sub(t))
                        }),
                    });
                }
            }
        }
        // Input ingestion can cancel an unsigned intent before the planner emits
        // any operations. Track only outstanding shadow plans, not order history.
        pilot.shadow_plans.retain(|id, market| {
            if let Some(order) = next.execution.orders().get(id) {
                if !order.unsigned {
                    return false;
                }
                if !order.terminal() {
                    return true;
                }
            }
            let reason = decisions
                .valuations
                .iter()
                .find(|value| value.market == *market && value.reason != "ready")
                .map_or("closed_before_preparation", |value| value.reason.as_str());
            log.emit(Event::Unsent {
                id: *id,
                market: *market,
                strategy_sequence: event.sequence,
                reason: reason.into(),
                age_ms: self.account.wvm_plan_at(*id).and_then(|t| {
                    pm_venue::wall_time_ns()
                        .ok()
                        .and_then(|ns| (ns / 1_000_000).checked_sub(t))
                }),
            });
            false
        });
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
    pub(super) fn btc5_log_reply(
        &self,
        before: Option<OrderView>,
        reply: &Reply,
        seen: Seen,
        reply_seq: u64,
        decision_seq: u64,
    ) {
        let Some(row) = self.btc5_log_order(reply.id) else {
            return;
        };
        let previous = before.map(|o| o.state);
        let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) else {
            return;
        };
        let source = match reply.method.as_str() {
            "POST" => "POST",
            "GET" => "GET",
            "DELETE" => "DELETE",
            _ => "other_reply",
        };
        let request_seq = reply
            .auth
            .as_ref()
            .map(|a| a.request.seq)
            .filter(|seq| *seq > 0);
        let applied = seen.applied(source, request_seq, reply_seq, decision_seq);
        if let Some(label) = order_label(previous, row.state, source) {
            log.emit(Event::Order {
                label,
                row,
                status: reply.status,
                applied,
            });
        }
        if row.matched_micros > before.map_or(0, |order| order.matched_micros) {
            log.emit(Event::Match { row, applied });
        }
    }
    pub(super) fn btc5_log_cancel(&self, id: u64, request_seq: u64) {
        if let Some(row) = self.btc5_log_order(id) {
            if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
                log.emit(Event::CancelCommitted {
                    row,
                    seen: log.seen(Instant::now(), None),
                    request_seq,
                });
            }
        }
    }
    pub(super) fn btc5_log_fill(
        &self,
        before: Option<OrderView>,
        decision: &ExecutionDecision,
        seen: Seen,
        decision_seq: u64,
    ) {
        let Some(row) = self.btc5_log_order(decision.input.id) else {
            return;
        };
        let delta = row
            .executed_micros
            .saturating_sub(before.map_or(0, |o| o.executed_micros));
        if delta != 0 {
            if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
                let source = if decision.receipt {
                    "receipt"
                } else {
                    "execution_import"
                };
                log.emit(Event::Fill {
                    row,
                    delta,
                    cost: decision.input.collateral_micros,
                    cash_fee: decision.input.cash_fee_micros,
                    share_fee: decision.input.share_fee_micros,
                    applied: seen.applied(source, None, decision.evidence_seq, decision_seq),
                });
            }
        }
    }
}
fn order_label(
    previous: Option<OrderState>,
    current: OrderState,
    method: &str,
) -> Option<&'static str> {
    use OrderState::*;
    if method == "DELETE" {
        // DELETE reports the cancel attempt. The exact-order GET can still
        // be required to confirm the order's terminal state.
        return Some("CANCEL");
    }
    let posting = method == "POST";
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
            Self::Window { start, index, total } => format!(
                "WINDOW  {index}/{total} | {} – {}",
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
            Self::ShadowPlan { id, market, decision_ms, strategy_sequence, leg, taker, price_pips, quantity_micros, planning_us, journal, published_ms, book } => {
                let quote = book.unwrap_or_default();
                let p = journal.phases;
                let before_digest_us = micros(p.before_digest);
                let snapshot_us = micros(p.snapshot);
                let ingest_us = micros(p.ingest);
                let policy_us = micros(p.policy);
                let validate_us = micros(p.validation);
                let after_digest_us = micros(p.after_digest);
                let plan_wal_us = micros(journal.total);
                let plan_recheck_us = micros(journal.recheck);
                let plan_append_us = micros(journal.append);
                let audit_setup_us = micros(journal.audit_setup);
                let audit_snapshot_us = micros(journal.audit_snapshot);
                let audit_collect_us = micros(journal.audit_collect);
                let audit_backlog = journal.audit_backlog;
                let plan_sync_deferred = journal.deferred;
                let plan_commit_us = micros(journal.commit);
                format!("PLAN #{id} | market={market} | {leg:?} | taker={taker} | price_pips={price_pips} | quantity_micros={quantity_micros} | decision_ms={decision_ms} | strategy_seq={strategy_sequence} | planning_us={planning_us} | before_digest_us={before_digest_us} | snapshot_us={snapshot_us} | ingest_us={ingest_us} | policy_us={policy_us} | validate_us={validate_us} | after_digest_us={after_digest_us} | plan_wal_us={plan_wal_us} | plan_recheck_us={plan_recheck_us} | audit_setup_us={audit_setup_us} | audit_snapshot_us={audit_snapshot_us} | audit_collect_us={audit_collect_us} | audit_backlog={audit_backlog} | plan_sync_deferred={plan_sync_deferred} | plan_append_us={plan_append_us} | plan_commit_us={plan_commit_us} | published_ms={} | book_ms={} | bid_pips={} | ask_pips={} | bid_qty_micros={} | ask_qty_micros={}", optional(published_ms), optional(quote.depth_at_ms), optional(quote.bid_pips.map(u64::from)), optional(quote.ask_pips.map(u64::from)), optional(quote.bid_size_micros.and_then(|v| u64::try_from(v).ok())), optional(quote.ask_size_micros.and_then(|v| u64::try_from(v).ok())))
            }
            Self::WriteAttempt { id, first_write_ms, decision_to_write_ms, book_receipt_to_write_ms } =>
                format!("WRITE_ATTEMPT #{id} | first_write_ms={first_write_ms} | decision_to_write_ms={} | book_receipt_to_write_ms={}", optional(decision_to_write_ms), optional(book_receipt_to_write_ms)),
            Self::MakerRecheck { id, age_ms, eligible } => format!("MAKER_RECHECK #{id} | age_ms={age_ms} | eligible={eligible}"),
            Self::ShadowDispatchHold { id, reason } => format!("HOLD #{id} | reason={reason}"),
            Self::WvmPrepared { id, prepared_ms, decision_to_prepared_ms, sign_us, pre_sign_hit, sync_us, wait_us, place_started_ms, first_checks_us, post_sign_to_wal_us, post_sign_checks_us, final_gate_us, record_setup_us, wal_queue_us, wal_pickup_us, wal_market_plans, durable_apply_us, checked_depth } => {
                let (book, buy_depth) = checked_depth.map_or((None, None), |(book, qty)| (Some(book), u64::try_from(qty).ok()));
                format!("PREPARED #{id} | presign_hit={pre_sign_hit} | signing_us={sign_us} | wal_io_us={sync_us} | wal_wait_us={wait_us} | prepared_ms={} | decision_to_prepared_ms={} | place_started_ms={} | first_checks_us={first_checks_us} | post_sign_to_wal_us={post_sign_to_wal_us} | post_sign_checks_us={post_sign_checks_us} | final_gate_us={final_gate_us} | record_setup_us={record_setup_us} | wal_queue_us={wal_queue_us} | wal_pickup_us={wal_pickup_us} | wal_market_plans={wal_market_plans} | durable_apply_us={durable_apply_us} | checked_book_ms={} | checked_bid_pips={} | checked_ask_pips={} | asks_through_limit_micros={}", optional(prepared_ms), optional(decision_to_prepared_ms), optional(place_started_ms), optional(book.and_then(|b| b.depth_at_ms)), optional(book.and_then(|b| b.bid_pips).map(u64::from)), optional(book.and_then(|b| b.ask_pips).map(u64::from)), optional(buy_depth))
            }
            Self::Unsent { id, market, strategy_sequence, reason, age_ms } => {
                format!("UNSENT  #{id} | market={market} | local_plan_canceled | reason={reason} | strategy_seq={strategy_sequence} | abandoned_age_ms={}", optional(age_ms))
            }
            Self::Order { label, row, status, applied } => {
                let http = if status == 0 {
                    String::new()
                } else {
                    format!(" | HTTP {status}")
                };
                format!(
                    "{label:<7} {} | {} sh @ {}.{:02}¢ | {:?}{http} | {}",
                    row.label(),
                    shares(row.quantity_micros),
                    row.price_pips / 100,
                    row.price_pips % 100,
                    row.state,
                    applied.fields(),
                )
            }
            Self::CancelCommitted { row, seen, request_seq } => format!(
                "CANCEL  {} | {} sh @ {}.{:02}¢ | {:?} | source=cancel_commit | {} | request_seq={request_seq}",
                row.label(),
                shares(row.quantity_micros),
                row.price_pips / 100,
                row.price_pips % 100,
                row.state,
                seen.fields(),
            ),
            Self::Fill {
                row,
                delta,
                cost,
                cash_fee,
                share_fee,
                applied,
            } => {
                if delta < 0 {
                    format!("ADJUST  {} | {} sh | {}", row.label(), shares(delta), applied.fields())
                } else {
                    format!(
                        "FILL    {} | {} sh | cost ${} | fee ${} / {} sh | {}",
                        row.label(),
                        shares(delta),
                        shares(cost),
                        shares(cash_fee),
                        shares(share_fee),
                        applied.fields(),
                    )
                }
            }
            Self::Match { row, applied } => format!(
                "MATCH   {} | CLOB {} / {} sh | {}",
                row.label(),
                shares(row.matched_micros),
                shares(row.quantity_micros),
                applied.fields(),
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
    assert_eq!(order_label(Some(Live), Live, "GET"), None);
    assert_eq!(order_label(Some(Unknown), Ack, "POST"), Some("ORDER"));
    assert_eq!(order_label(Some(Unknown), Unknown, "POST"), Some("PENDING"));
    assert_eq!(
        order_label(Some(CancelInFlight), Canceled, "GET"),
        Some("CANCEL")
    );
    assert_eq!(
        order_label(Some(CancelInFlight), CancelInFlight, "DELETE"),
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

#[cfg(test)]
fn sample_order(id: u64, state: OrderState, leg: Leg) -> OrderView {
    OrderView {
        state,
        id,
        leg: Some(leg),
        post_only: true,
        price_pips: 4300,
        quantity_micros: 10_000_000,
        matched_micros: 2_000_000,
        executed_micros: 0,
    }
}

#[test]
fn batch_lines_share_a_response_time_and_keep_individual_wal_sequences() {
    let seen = Seen {
        at: Instant::now(),
        unix_ms: Some(1_796_639_501_123),
        mono_us: 123_000,
        request_us: Some(345_000),
    };
    let up = Event::Order {
        label: "ORDER",
        row: sample_order(17, OrderState::Ack, Leg::Up),
        status: 200,
        applied: seen.applied("POST", Some(18), 20, 21),
    }
    .line();
    let down = Event::Order {
        label: "PENDING",
        row: sample_order(18, OrderState::Unknown, Leg::Down),
        status: 0,
        applied: seen.applied("POST", Some(19), 22, 23),
    }
    .line();
    for line in [&up, &down] {
        assert!(line.contains("source=POST | seen_ms=1796639501123 | seen_mono_us=123000"));
        assert!(line.contains("request_us=345000"));
    }
    assert!(up.contains("#17 BUY UP MAKER"));
    assert!(up.ends_with("request_seq=18 | evidence_seq=20 | decision_seq=21"));
    assert!(down.contains("#18 BUY DOWN MAKER"));
    assert!(down.ends_with("request_seq=19 | evidence_seq=22 | decision_seq=23"));
}

#[test]
fn lifecycle_sources_distinguish_cancel_intent_lookup_match_and_receipt() {
    let seen = Seen {
        at: Instant::now(),
        unix_ms: None,
        mono_us: 123_000,
        request_us: None,
    };
    let row = sample_order(17, OrderState::CancelInFlight, Leg::Up);
    let cancel = Event::CancelCommitted {
        row,
        seen,
        request_seq: 24,
    }
    .line();
    let lookup_match = Event::Match {
        row,
        applied: seen.applied("GET", None, 27, 28),
    }
    .line();
    let fill = Event::Fill {
        row,
        delta: 2_000_000,
        cost: 860_000,
        cash_fee: 0,
        share_fee: 0,
        applied: seen.applied("receipt", None, 29, 30),
    }
    .line();
    assert!(cancel.contains("source=cancel_commit | seen_ms=- | seen_mono_us=123000"));
    assert!(cancel.ends_with("request_seq=24"));
    assert!(!cancel.contains("evidence_seq"));
    assert!(lookup_match.starts_with("MATCH   #17"));
    assert!(lookup_match.contains("source=GET"));
    assert!(lookup_match.ends_with("request_seq=- | evidence_seq=27 | decision_seq=28"));
    assert!(fill.starts_with("FILL    #17"));
    assert!(fill.contains("source=receipt"));
    assert!(fill.ends_with("request_seq=- | evidence_seq=29 | decision_seq=30"));
}
