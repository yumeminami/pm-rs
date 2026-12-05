//! Publish bounded evidence and account balances via atomic file replacement.
//! The report exposes verdict ceilings and leaves statistical acceptance to
//! offline analysis. Rejected: guessing missing observations or outcomes.
//! Keep the complete strategy row schema together so its labels, metrics and
//! evidence can be reviewed against the acceptance report.
mod controls;

use crate::{
    guard::Guard,
    journal::{Body, Closed, Fact},
    registry::hex,
    runner::{GapCause, Quarantine},
    wire::record::RecordKind,
};
use pm_strategy::{
    Account, AccountVariant, Asset, Event, Gap, Market, OutcomeId, Pack, Strategy, StrategyId,
    Style, WindowId,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
};

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temp, path)?;
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn shanghai(ms: u64) -> String {
    let local = (ms / 1000).saturating_add(28_800);
    let days = (local / 86_400).saturating_add(719_528);
    let cycles = days / 146_097;
    let mut year = cycles.saturating_mul(400);
    let mut day = days % 146_097;
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    loop {
        let length = if leap(year) { 366 } else { 365 };
        if day < length {
            break;
        }
        day = day.saturating_sub(length);
        year = year.saturating_add(1);
    }
    let mut month = 1_u64;
    for length in [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ] {
        if day < length {
            break;
        }
        day = day.saturating_sub(length);
        month = month.saturating_add(1);
    }
    let day = day.saturating_add(1);
    let clock = local % 86_400;
    let (h, m, s, frac) = (clock / 3600, (clock / 60) % 60, clock % 60, ms % 1000);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{frac:03}+08:00")
}

pub(crate) fn stream(id: &str, variant: AccountVariant) -> String {
    let suffix = match variant {
        AccountVariant::Primary => "",
        AccountVariant::L500 => "@L500",
        AccountVariant::L2000 => "@L2000",
        AccountVariant::Depth50 => "@D50",
        AccountVariant::MakerS1Optimistic => "@S1",
        AccountVariant::MakerS2Queue150 => "@S2",
        AccountVariant::MakerS3L2000 => "@S3",
    };
    format!("accounts/{id}{suffix}")
}

#[derive(Default)]
struct Samples {
    decisions: BTreeMap<WindowId, Value>,
    worst: Vec<(i64, Value)>,
    no_fill: VecDeque<Value>,
    rejects: VecDeque<Value>,
}

#[derive(Default)]
struct Token {
    last_book: Option<u64>,
    gap_at: Option<u64>,
    explicit_mismatch: bool,
    gaps: u64,
    connected: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Coverage {
    eligible_windows: u64,
    healthy_windows: u64,
}

#[derive(Default)]
struct WindowCoverage {
    tagged_print: bool,
    early_quotes: u8,
    healthy: BTreeMap<&'static str, bool>,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "live"), allow(dead_code))]
pub(crate) enum LiveObservation {
    Heartbeat(FeedCounters),
    TradeFee { bps: u32, rate_ppm: u32 },
}

#[derive(Clone, Copy, Default, Serialize)]
pub(crate) struct FeedCounters {
    pub drops: u64,
    pub spot_drops: u64,
    pub spot_gaps: u64,
    pub spot_connections: u64,
    pub discovery_missed: u64,
    pub discovery_late: u64,
    pub final_price_count: u64,
    pub final_price_delay_sum_ms: u64,
    pub final_price_delay_max_ms: u64,
    pub print_side_expected: u64,
    pub print_side_opposite: u64,
    pub print_side_both: u64,
    pub print_side_neither: u64,
    pub book_checks: u64,
    pub book_checks_unavailable: u64,
}

#[derive(Default, Serialize)]
struct LiveEvidence {
    workers: FeedCounters,
    price_to_beat_count: u64,
    price_to_beat_delay_sum_ms: u64,
    price_to_beat_delay_max_ms: u64,
    pre_open_books: u64,
    pre_open_both_tokens_by_t_minus_30: u64,
    pre_open_prints: u64,
    trade_fee_checked: u64,
    trade_fee_mismatches: u64,
    trade_fee_zero_vs_005: u64,
    rest_book_mismatches: u64,
    m1_confirmed: u64,
    m1_unconfirmed: u64,
}

#[derive(Default)]
pub(crate) struct Evidence {
    samples: BTreeMap<String, Samples>,
    control_mismatches: BTreeMap<String, BTreeSet<&'static str>>,
    negative_control_decisions: u64,
    live: LiveEvidence,
    windows: BTreeMap<WindowId, WindowCoverage>,
    coverage: BTreeMap<String, Coverage>,
    seen: u64,
    tokens: BTreeMap<OutcomeId, Token>,
    gaps: VecDeque<Value>,
    pending_gaps: VecDeque<Value>,
    pub(crate) proxy: bool,
    pub(crate) ready: bool,
}

impl Evidence {
    pub(crate) fn clear_samples(&mut self) {
        self.samples.clear();
        self.control_mismatches.clear();
        self.negative_control_decisions = 0;
        self.coverage.clear();
        self.seen = 0;
        self.gaps.clear();
    }

    pub(crate) fn discard_strategy(&mut self, id: StrategyId) {
        let primary = stream(id.0, AccountVariant::Primary);
        self.samples.retain(|key, _| {
            key != &primary
                && !key
                    .strip_prefix(&primary)
                    .is_some_and(|suffix| suffix.starts_with('@'))
        });
        self.control_mismatches.remove(id.0);
        if id.0 == "S035" {
            self.negative_control_decisions = 0;
        }
        self.coverage.remove(id.0);
        for window in self.windows.values_mut() {
            window.healthy.remove(id.0);
        }
    }

    pub(crate) fn observe_live(
        &mut self,
        event: &Event,
        cause: Option<GapCause>,
        diagnostic: Option<LiveObservation>,
        market: &Market,
    ) {
        let live = &mut self.live;
        match diagnostic {
            Some(LiveObservation::Heartbeat(counters)) => live.workers = counters,
            Some(LiveObservation::TradeFee { bps, rate_ppm }) => {
                live.trade_fee_checked = live.trade_fee_checked.saturating_add(1);
                if bps.saturating_mul(100) != rate_ppm {
                    live.trade_fee_mismatches = live.trade_fee_mismatches.saturating_add(1);
                    live.trade_fee_zero_vs_005 = live
                        .trade_fee_zero_vs_005
                        .saturating_add(u64::from(bps == 0 && rate_ppm == 50_000));
                }
            }
            None => {}
        }
        let pre_open = |token| {
            market.for_token(token).is_some_and(|window| {
                window.len_s == 300 && event.at_ms() < window.id.t0_s.saturating_mul(1000)
            })
        };
        match event {
            Event::StrikeKnown {
                at_ms,
                window,
                source: pm_strategy::StrikeSource::Gamma,
                ..
            } => {
                let delay = at_ms.saturating_sub(window.t0_s.saturating_mul(1000));
                live.price_to_beat_count = live.price_to_beat_count.saturating_add(1);
                live.price_to_beat_delay_sum_ms =
                    live.price_to_beat_delay_sum_ms.saturating_add(delay);
                live.price_to_beat_delay_max_ms = live.price_to_beat_delay_max_ms.max(delay);
            }
            Event::Book {
                token, fresh: true, ..
            } if pre_open(*token) => {
                live.pre_open_books = live.pre_open_books.saturating_add(1);
                if let Some(window) = market.for_token(*token).filter(|w| {
                    w.id.t0_s.saturating_mul(1000).saturating_sub(event.at_ms()) >= 30_000
                }) {
                    if let Some(coverage) = self.windows.get_mut(&window.id) {
                        let old = coverage.early_quotes;
                        coverage.early_quotes |= if *token == window.up { 1 } else { 2 };
                        if old != 3 && coverage.early_quotes == 3 {
                            live.pre_open_both_tokens_by_t_minus_30 =
                                live.pre_open_both_tokens_by_t_minus_30.saturating_add(1);
                        }
                    }
                }
            }
            Event::Print(print) if pre_open(print.token) => {
                live.pre_open_prints = live.pre_open_prints.saturating_add(1)
            }
            Event::FeedGap { .. } if matches!(cause, Some(GapCause::BookMismatch)) => {
                live.rest_book_mismatches = live.rest_book_mismatches.saturating_add(1)
            }
            _ => {}
        }
    }

    pub(crate) fn observe_live_record(&mut self, record: &pm_strategy::account::Record) {
        if record.variant != AccountVariant::Primary {
            return;
        }
        match record.kind {
            pm_strategy::account::RecordKind::QueueAdvance { .. } => {
                self.live.m1_confirmed = self.live.m1_confirmed.saturating_add(1)
            }
            pm_strategy::account::RecordKind::MakerPrintUnconfirmed { count } => {
                self.live.m1_unconfirmed = self.live.m1_unconfirmed.saturating_add(count);
            }
            _ => {}
        }
    }

    pub(crate) fn event(&mut self, event: &Event, gap_cause: Option<GapCause>, pack: &Pack) {
        let market = pack.market();
        let at = event.at_ms();
        match event {
            Event::WindowOpen { window, .. } if market.window(window.id).is_some() => {
                self.open(window.id, pack);
                self.proxy |= window.k_micros.is_some();
            }
            Event::StrikeKnown {
                source: pm_strategy::StrikeSource::Proxy,
                ..
            } => self.proxy = true,
            Event::Book {
                token, fresh: true, ..
            } if market.for_token(*token).is_some() => {
                let row = self.tokens.entry(*token).or_default();
                if let Some(start) = row.gap_at.take().or(row.last_book) {
                    let duration = at.saturating_sub(start);
                    if duration > 2000 || !row.connected {
                        let gap = json!({"token":token.0,"start_ms":start,
                            "start":shanghai(start),"end_ms":at,"duration_ms":duration,
                            "kind":if row.explicit_mismatch {"resync"} else if row.connected {"silence"} else {"reconnect"}});
                        push_recent(&mut self.gaps, gap.clone(), 50);
                        push_recent(&mut self.pending_gaps, gap, 50);
                    }
                }
                row.last_book = Some(at);
                row.connected = true;
                row.explicit_mismatch = false;
            }
            Event::FeedGap { gap, .. } => {
                for (token, row) in &mut self.tokens {
                    if match gap {
                        Gap::Token(id) => id == token,
                        Gap::Asset(asset) => market
                            .for_token(*token)
                            .is_some_and(|w| w.id.asset == *asset),
                    } {
                        row.gaps = row.gaps.saturating_add(1);
                        row.connected = false;
                        row.gap_at.get_or_insert(at);
                        row.explicit_mismatch = matches!(gap_cause, Some(GapCause::BookMismatch));
                        let kind = match gap_cause {
                            Some(GapCause::BookMismatch) => "book_mismatch",
                            Some(GapCause::Disconnect) => "disconnect",
                            None => "feed_gap",
                        };
                        let gap = json!({"token":token.0,"start_ms":at,
                            "start":shanghai(at),"kind":kind});
                        push_recent(&mut self.gaps, gap.clone(), 50);
                        push_recent(&mut self.pending_gaps, gap, 50);
                    }
                }
            }
            Event::WindowResolved { window, .. } => {
                self.windows.remove(window);
            }
            Event::Print(print) if print.wallet_tag.is_some() => {
                if let Some(coverage) = market
                    .for_token(print.token)
                    .and_then(|w| self.windows.get_mut(&w.id))
                {
                    coverage.tagged_print = true;
                }
            }
            _ => {}
        }
        self.observe_health(market);
    }

    fn open(&mut self, id: WindowId, pack: &Pack) {
        if self.windows.contains_key(&id) {
            return;
        }
        self.seen = self.seen.saturating_add(1);
        let window = self.windows.entry(id).or_default();
        for (strategy, account) in pack.accounts() {
            let spec = strategy.spec();
            if account.variant == AccountVariant::Primary
                && spec.horizon_s == id.len_s
                && spec.assets.contains(&id.asset)
            {
                let id = account.id().0;
                let row = self.coverage.entry(id.to_owned()).or_default();
                row.eligible_windows = row.eligible_windows.saturating_add(1);
                window.healthy.insert(id, false);
            }
        }
    }

    fn observe_health(&mut self, market: &Market) {
        self.windows.retain(|id, _| market.window(*id).is_some());
        self.tokens
            .retain(|token, _| market.for_token(*token).is_some());
        self.ready = false;
        for window in market.windows() {
            let id = window.id;
            let healthy = !market.clock_paused()
                && !market.spot_paused(id.asset)
                && market.composite(id.asset).is_some()
                && market.mid(window.up).is_some()
                && market.mid(window.down).is_some()
                && market.fee_schedule(id).is_some();
            self.ready |= healthy;
            if !healthy {
                continue;
            }
            if let Some(coverage) = self.windows.get_mut(&id) {
                for (&strategy, observed) in &mut coverage.healthy {
                    let extra_healthy = match strategy {
                        "S018" => coverage.tagged_print,
                        "S029" | "S099" => market.strike(window).is_some_and(|strike| {
                            strike.source == pm_strategy::StrikeSource::Gamma
                        }),
                        "S083" => {
                            !market.spot_paused(Asset::Btc)
                                && market.composite(Asset::Btc).is_some()
                        }
                        _ => true,
                    };
                    if !*observed && extra_healthy {
                        *observed = true;
                        let row = self.coverage.entry(strategy.to_owned()).or_default();
                        row.healthy_windows = row.healthy_windows.saturating_add(1);
                    }
                }
            }
        }
    }

    pub(crate) fn fact(&mut self, key: &str, fact: &Fact) {
        if let Body::Record {
            id,
            variant: crate::wire::record::AccountVariant::Primary,
            kind,
            ..
        } = &fact.body
        {
            if id == "S035"
                && matches!(kind, RecordKind::Decision { evidence, .. } if evidence.counted)
            {
                self.negative_control_decisions = self.negative_control_decisions.saturating_add(1);
            }
            if let Some(reason) = controls::mismatch(id, kind) {
                self.control_mismatches
                    .entry(id.clone())
                    .or_default()
                    .insert(reason);
            }
        }
        let Body::Record {
            window: Some(window),
            kind,
            ..
        } = &fact.body
        else {
            return;
        };
        let window: WindowId = (*window).into();
        let row = self.samples.entry(key.to_owned()).or_default();
        let at = fact.at_ms;
        row.decisions.retain(|id, _| {
            at / 1000
                <= id
                    .t0_s
                    .saturating_add(u64::from(id.len_s))
                    .saturating_add(21_600)
        });
        match kind {
            RecordKind::Decision { evidence, .. } => {
                row.decisions.insert(
                    window,
                    json!({"slug":evidence.slug,
                    "at_ms":at,"at":shanghai(at),"entry_pips":evidence.order.order_limit_pips,
                    "p_model_ppm":evidence.p_model_ppm,"pm_ppm":evidence.order.pm_ppm,
                    "edge_ppm":evidence.order.gate_margin_ppm}),
                );
            }
            RecordKind::Fill { avg_price_ppm, .. } => {
                if let Some(Value::Object(entry)) = row.decisions.get_mut(&window) {
                    entry.insert("entry_ppm".into(), json!(avg_price_ppm));
                }
            }
            RecordKind::NoFill { reason } => push_recent(
                &mut row.no_fill,
                json!({"at_ms":at,"at":shanghai(at),"window":slug(window),"reason":reason,
                    "decision":row.decisions.get(&window)}),
                5,
            ),
            RecordKind::GateReject(reject)
                if reject
                    .edge_ppm
                    .is_some_and(|ppm| (40_000..50_000).contains(&ppm)) =>
            {
                push_recent(
                    &mut row.rejects,
                    json!({"at_ms":at,"at":shanghai(at),"window":slug(window),
                    "price_pips":reject.price_pips,"edge_ppm":reject.edge_ppm,
                    "decision":row.decisions.get(&window)}),
                    5,
                )
            }
            RecordKind::Settle {
                up_won, pnl_micros, ..
            } => {
                row.worst.push((
                    *pnl_micros,
                    json!({"outcome":if *up_won {"up"} else {"down"},
                    "at_ms":at,"at":shanghai(at),"window":slug(window),
                    "pnl_micros":pnl_micros,"decision":row.decisions.remove(&window)}),
                ));
                row.worst.sort_by_key(|(pnl, _)| *pnl);
                row.worst.truncate(5);
            }
            _ => {}
        }
    }

    pub(crate) fn heartbeat(&self, market: &Market) -> Value {
        let feeds: Vec<_> = self
            .tokens
            .iter()
            .map(|(id, token)| {
                json!({
                    "token":id.0, "connected":token.connected, "gaps":token.gaps,
                    "last_book_ms":token.last_book,"book_fresh":market.book_fresh(*id),
                })
            })
            .collect();
        let spot = |asset| {
            market.composite(asset).map(|composite| json!({
            "price_micros":composite.price_micros, "dispersion_bp_ppm":composite.dispersion_bp_ppm,
            "venues":composite.venues.into_iter().flatten().map(|(venue,age)| {
                let venue: crate::wire::event::Venue = venue.into();
                json!({"venue":venue,"age_ms":age})
            }).collect::<Vec<_>>(),
        }))
        };
        json!({"books":feeds,"spot_btc_paused":market.spot_paused(Asset::Btc),
            "spot_eth_paused":market.spot_paused(Asset::Eth),"clock_paused":market.clock_paused(),
            "btc_spot":spot(Asset::Btc),"eth_spot":spot(Asset::Eth),
            "active_windows":self.windows.len()})
    }

    pub(crate) fn capture_heartbeat(&mut self, market: &Market) -> Value {
        json!({"feeds":self.heartbeat(market), "coverage":self.coverage,
            "windows_seen":self.seen, "k_proxy":self.proxy,
            "gaps":std::mem::take(&mut self.pending_gaps)})
    }

    pub(crate) fn recover_heartbeat(&mut self, value: Value) -> io::Result<()> {
        #[derive(Deserialize)]
        struct State {
            coverage: BTreeMap<String, Coverage>,
            windows_seen: u64,
            k_proxy: bool,
            gaps: Vec<Value>,
        }
        let state: State = serde_json::from_value(value)?;
        self.coverage = state.coverage;
        self.seen = state.windows_seen;
        self.proxy |= state.k_proxy;
        for gap in state.gaps {
            push_recent(&mut self.gaps, gap, 50);
        }
        Ok(())
    }

    fn row(
        &self,
        strategy: &dyn Strategy,
        account: &Account,
        state: &Process,
        market: &Market,
    ) -> Value {
        use pm_strategy::account::Status;
        let spec = strategy.spec();
        let counted = account.counters().trades;
        let registration = account
            .registered
            .filter(|r| r.registered_at_ms <= state.at_ms);
        let (eligible, healthy) = self
            .coverage
            .get(account.id().0)
            .map_or((0, 0), |row| (row.eligible_windows, row.healthy_windows));
        let spot_gap = market.windows().any(|w| {
            w.len_s == spec.horizon_s
                && spec.assets.contains(&w.id.asset)
                && market.spot_paused(w.id.asset)
        });
        let book_gap = market.windows().any(|w| {
            w.len_s == spec.horizon_s && spec.assets.contains(&w.id.asset) && market.feed_gap(w)
        });
        let fee_blocked: Vec<_> = spec
            .assets
            .iter()
            .copied()
            .filter(|asset| account.fee_blocked(*asset, spec.horizon_s))
            .map(crate::wire::event::Asset::from)
            .collect();
        let (label, status) = match account.status() {
            Status::InvalidBug => ("INVALID_BUG", "realised_gate"),
            Status::Stopped { reason } => ("STOPPED", reason),
            Status::PaperPaused => ("CONTROL", "paper_paused"),
            _ if registration.is_none() => ("REGISTRY_REFUSED", "registry_refused"),
            _ if state.stop_reason.is_some_and(|reason| reason != "eof") => {
                ("STOPPED", "process_stop")
            }
            _ if market.clock_paused()
                || spot_gap
                || book_gap
                || fee_blocked.len() == spec.assets.len()
                || (state.mode == "live" && !self.ready) =>
            {
                ("PAUSED_DATA", "paused_data")
            }
            _ if spec.control => ("CONTROL", "control"),
            _ if counted < 50 => ("LOW_POWER", "running"),
            _ => ("RUNNING", "running"),
        };
        let ceiling = if spec.control {
            "CONTROL"
        } else if spec.style == Style::Maker {
            "PASS_PAPER_M"
        } else {
            "PASS_PAPER"
        };
        let c = account.counters();
        let edge = ratio(
            i128::from(account.net_pnl_micros()),
            i128::from(c.closed_shares_micros),
        );
        let samples = self.samples.get(&stream(account.id().0, account.variant));
        json!({
            "id":account.id().0, "variant":format!("{:?}", account.variant),
            "kind":if spec.control {"control"} else {"candidate"}, "label":label, "status":status,
            "risk_status":format!("{:?}",account.status()),"verdict_ceiling":ceiling,
            "queue_modeled":spec.style == Style::Maker, "runtime_sha":state.runtime,
            "card_hash":registration.map(|r|hex(&r.card_hash)), "registry_seq":registration.map(|r|r.seq),
            "registered_at_ms":registration.map(|r|r.registered_at_ms),
            "registered_at":registration.map(|r|shanghai(r.registered_at_ms)),
            "n":counted, "trades":counted, "open_positions":account.positions().len(), "wins":c.wins,
            "hit_rate_ppm":ratio(i128::from(c.wins),i128::from(c.trades)),
            "net_pnl_micros":account.net_pnl_micros(), "cash_micros":account.cash_micros(),
            "fees_micros":c.fees_micros, "edge_ppm":edge, "edge_pp":edge.map(percentage_points),
            "max_drawdown_ppm":account.max_drawdown_ppm(), "gate_rejects":c.gate_rejects,
            "gate_report_fail":c.gate_report_fail, "stale_leg":c.stale_leg,
            "no_fill":c.no_fill, "min_size":c.min_size_skips,
            "flags":{"card_missing":account.card_missing() && !spec.control,
                "wallet_feed_missing":c.wallet_feed_missing || (account.id().0 == "S018" && state.mode == "live"),
                "q_own_only":c.q_own_only, "k_proxy":self.proxy,
                "control_drift":false},
            "kill_triggers":{"spot_gap":spot_gap,"book_gap":book_gap,"clock_skew":market.clock_paused(),
                "fee_mismatch":c.fee_mismatch,"fee_blocked_assets":fee_blocked,
                "invalid_bug":label == "INVALID_BUG","registry":registration.is_none()},
            "coverage":{"eligible_windows":eligible,"healthy_windows":healthy}, "uptime_s":state.uptime(),
            "ws_gaps":self.gaps,
            "failure_samples":{"worst_trades":samples.map(|s|s.worst.iter().map(|(_,v)|v).collect::<Vec<_>>()).unwrap_or_default(),
                "no_fill":samples.map(|s|&s.no_fill).cloned().unwrap_or_default(),
                "gate_rejects":samples.map(|s|&s.rejects).cloned().unwrap_or_default()}
        })
    }
}

fn push_recent<T>(rows: &mut VecDeque<T>, row: T, limit: usize) {
    if rows.len() >= limit {
        rows.pop_front();
    }
    rows.push_back(row);
}

fn slug(w: WindowId) -> String {
    let asset = match w.asset {
        Asset::Btc => "btc",
        Asset::Eth => "eth",
    };
    format!("{asset}-updown-{}m-{}", w.len_s / 60, w.t0_s)
}

fn ratio(numerator: i128, denominator: i128) -> Option<i64> {
    i64::try_from(numerator.checked_mul(1_000_000)?.checked_div(denominator)?).ok()
}
fn percentage_points(ppm: i64) -> String {
    let magnitude = ppm.unsigned_abs();
    let prefix = if ppm < 0 { "-" } else { "" };
    format!("{prefix}{}.{:04}", magnitude / 10_000, magnitude % 10_000)
}

pub(crate) struct Process {
    pub started_at_ms: u64,
    pub at_ms: u64,
    pub stop_reason: Option<&'static str>,
    pub mode: &'static str,
    pub runtime: &'static str,
}
impl Process {
    fn uptime(&self) -> u64 {
        self.at_ms.saturating_sub(self.started_at_ms) / 1000
    }
}

pub(crate) fn publish(
    dir: &Path,
    pack: &Pack,
    evidence: &Evidence,
    state: &Process,
    guard: &Guard,
    files: Vec<&Closed>,
    quarantined: &BTreeMap<StrategyId, Quarantine>,
) -> io::Result<()> {
    let mut reasons = harness_reasons(pack, evidence);
    for row in quarantined.values() {
        if pm_strategy::strategies::by_id(row.id).is_some_and(|strategy| strategy.spec().control) {
            reasons
                .entry(row.id.into())
                .or_default()
                .insert("quarantined");
        }
    }
    let harness_valid = reasons.is_empty();
    let mut rows = Vec::new();
    let mut shadows: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (strategy, account) in pack.accounts() {
        let mut row = evidence.row(strategy, account, state, pack.market());
        if let Some(fields) = row
            .as_object_mut()
            .filter(|_| !strategy.spec().control && !harness_valid)
        {
            fields.insert("verdict_ceiling".into(), json!("NOT_EVALUABLE"));
            fields.insert("verdict_ceiling_reason".into(), json!("control_mismatch"));
        }
        if account.variant == AccountVariant::Primary {
            if let Some(flags) = row.get_mut("flags").and_then(Value::as_object_mut) {
                flags.insert(
                    "control_drift".into(),
                    json!(reasons.contains_key(account.id().0)),
                );
            }
            rows.push((account.net_pnl_micros(), account.id().0, row));
        } else {
            if let Some(object) = row
                .as_object_mut()
                .filter(|_| harness_valid || strategy.spec().control)
            {
                object.remove("verdict_ceiling");
            }
            shadows.entry(account.id().0).or_default().push(row);
        }
    }
    rows.sort_by_key(|(net, id, _)| (std::cmp::Reverse(*net), *id));
    let markdown = render_markdown(state, harness_valid, &mut rows, &mut shadows, quarantined);
    let replay = state.mode == "replay";
    let report = json!({
        "harness_valid":harness_valid,
        "harness_reasons":reasons,
        "process":{"mode":state.mode,"started_at_ms":state.started_at_ms,"started_at":shanghai(state.started_at_ms),
            "at_ms":state.at_ms,"at":shanghai(state.at_ms),"uptime_s":state.uptime(),"stop_reason":state.stop_reason,
            "journal_sync_confirmed":state.stop_reason != Some("journal_error"),
            "windows_seen":evidence.seen,
            "last_disk_available_bytes":if replay {None} else {guard.disk_available},
            "rss_bytes":if replay {None} else {guard.rss_bytes},
            "feed_status":evidence.heartbeat(pack.market()), "runtime_sha":state.runtime},
        "live_diagnostics": (state.mode == "live").then(|| {
            let live = &evidence.live;
            let rate = ratio(i128::from(live.m1_confirmed), i128::from(live.m1_confirmed).saturating_add(i128::from(live.m1_unconfirmed)));
            let mut row = json!(live);
            if let Some(fields) = row.as_object_mut() {
                fields.insert("m1_confirmation_ppm".into(), json!(rate));
            }
            row
        }),
        "strategies":rows.into_iter().map(|(_,_,row)|row).collect::<Vec<_>>(),
        "closed_segments":files,
        "quarantined":quarantined.values().collect::<Vec<_>>(),
    });
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    bytes.push(b'\n');
    atomic_write(&dir.join("summary.json"), &bytes)?;
    atomic_write(&dir.join("summary.md"), markdown.as_bytes())
}

fn render_markdown(
    state: &Process,
    harness_valid: bool,
    rows: &mut [(i64, &'static str, Value)],
    shadows: &mut BTreeMap<&'static str, Vec<Value>>,
    quarantined: &BTreeMap<StrategyId, Quarantine>,
) -> String {
    let mut markdown = format!(
        "# Strategy paper pack\n\nUpdated {}\n\n",
        shanghai(state.at_ms)
    );
    if !harness_valid {
        markdown.insert_str(
            0,
            "> **HARNESS INVALID — CONTROL MISMATCH. Candidate results are NOT_EVALUABLE.**\n\n",
        );
    }
    if let Some(reason) = state.stop_reason {
        let _ = writeln!(markdown, "Stop reason `{reason}`\n");
    }
    markdown.push_str("| Strategy | Label | Counted | Net P&L (USDC micros) | Ceiling |\n|---|---|---:|---:|---|\n");
    for (net, id, row) in rows {
        let label = row.get("label").and_then(Value::as_str).unwrap_or_default();
        let ceiling = row
            .get("verdict_ceiling")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let count = row.get("n").and_then(Value::as_u64).unwrap_or_default();
        let _ = writeln!(markdown, "| {id} | {label} | {count} | {net} | {ceiling} |");
        if let Some(object) = row.as_object_mut() {
            object.insert(
                "shadows".into(),
                json!(shadows.remove(id).unwrap_or_default()),
            );
        }
    }
    append_quarantines(&mut markdown, quarantined);
    markdown
}

fn append_quarantines(markdown: &mut String, quarantined: &BTreeMap<StrategyId, Quarantine>) {
    if !quarantined.is_empty() {
        markdown.push_str("\n## Quarantined strategies\n\n");
        for row in quarantined.values() {
            let _ = writeln!(
                markdown,
                "- **{}** `{}` at `{}` — {}",
                row.id,
                row.reason,
                row.location(),
                row.detail
            );
        }
    }
}

fn harness_reasons(pack: &Pack, evidence: &Evidence) -> BTreeMap<String, BTreeSet<&'static str>> {
    use pm_strategy::account::Status;
    let mut reasons = BTreeMap::new();
    for (strategy, account) in pack.accounts() {
        if !strategy.spec().control || account.variant != AccountVariant::Primary {
            continue;
        }
        let id = account.id().0;
        let mut mismatch = evidence
            .control_mismatches
            .get(id)
            .cloned()
            .unwrap_or_default();
        if id == "S035" && evidence.negative_control_decisions > account.counters().gate_rejects {
            mismatch.insert("missing_equal_price_rejection");
        }
        match account.status() {
            Status::InvalidBug => {
                mismatch.insert("invalid_bug");
            }
            Status::Stopped { reason }
                if !matches!(reason, "drawdown" | "paper_stop" | "dd_exempt") =>
            {
                mismatch.insert(reason);
            }
            _ => {}
        }
        if !mismatch.is_empty() {
            reasons.insert(id.to_owned(), mismatch);
        }
    }
    reasons
}

#[cfg(test)]
mod tests;
