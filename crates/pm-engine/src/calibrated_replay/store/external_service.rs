//! One read-only, journal-owned BTC outcome Paper account per venue.
use super::{
    add,
    execution_evidence::{EvidenceInput, OrderInput, Timing},
    external_market::ExternalMarket,
    Event, Market, Opening, Outcome, Owner, Payout, Profile, Request,
};
use crate::{
    calibrated_replay::{Direction, Role},
    require, Error, Result,
};
use pm_feeds::outcome_venues::{self as feeds, Aggressor, Level, Snapshot, Trade, Venue};
use pm_oms::strategy::{
    paper_mm_signal, Book, Context, Limits, Outcome as Leg, PaperMmLane, PaperMmProfile,
    PaperMmStrategy, PaperRole, Portfolio, Position, Reservation,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

mod okx;

const STALE_MS: u64 = 2_000;
const LOOKBACK_LIMIT: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    venue: Venue,
    #[serde(default)]
    okx_websocket: bool,
    status_file: PathBuf,
    cash_micros: i64,
    window_cost_micros: i64,
    window_net_micros: i64,
    lot_micros: i64,
    delta_ppt: i64,
    settlement_fee_ppm: u32,
    timing: Timing,
}

impl Settings {
    fn check(&self) -> Result<()> {
        require(
            self.cash_micros > 0
                && (1..=self.cash_micros).contains(&self.window_cost_micros)
                && self.window_net_micros >= self.lot_micros
                && self.lot_micros >= 1_000_000
                && (1..=100_000_000_000).contains(&self.delta_ppt)
                && (!self.okx_websocket || self.venue == Venue::Okx)
                && self.settlement_fee_ppm <= 20_000
                && (self.venue != Venue::Okx || self.settlement_fee_ppm == 0),
            "external Paper settings",
        )?;
        self.timing.check()
    }
}

fn apply(owner: &mut Owner, events: Vec<Event>) -> Result<()> {
    if !events.is_empty() {
        owner.apply(
            Request {
                sequence: add(owner.sequence, 1)?,
                events,
            },
            None,
        )?;
    }
    Ok(())
}

fn market_input(at_ms: u64, input: EvidenceInput) -> Event {
    Event::MarketEvidence { at_ms, input }
}

fn price(value: i64, up: bool) -> Result<u32> {
    let adjusted = if up {
        value.checked_add(99)
    } else {
        Some(value)
    }
    .ok_or(Error::Invalid("external Paper price"))?;
    u32::try_from(adjusted.checked_div(100).unwrap_or_default())
        .map_err(|_| Error::Invalid("external Paper price"))
}

fn levels(rows: &[Level], asks: bool) -> Result<Vec<(u32, i64)>> {
    let mut result = BTreeMap::<u32, i64>::new();
    for row in rows {
        let pips = price(row.price_micros, asks)?;
        if !(1..10_000).contains(&pips) {
            continue;
        }
        let entry = result.entry(pips).or_default();
        *entry = entry
            .checked_add(row.size_micros)
            .ok_or(Error::Invalid("external Paper depth"))?;
    }
    let mut rows = result.into_iter().collect::<Vec<_>>();
    if !asks {
        rows.reverse();
    }
    Ok(rows)
}

fn quote(
    owner: &Owner,
    market: &Market,
    settings: &Settings,
    snap: &Snapshot,
    at: u64,
) -> Result<Vec<Event>> {
    let book = |side: &feeds::Side| -> Result<Book> {
        let bid = side
            .bids
            .first()
            .map(|b| price(b.price_micros, false))
            .transpose()?
            .filter(|p| (1..10_000).contains(p));
        let ask = side
            .asks
            .first()
            .map(|a| price(a.price_micros, true))
            .transpose()?
            .filter(|p| (1..10_000).contains(p));
        Ok(Book {
            bid_pips: bid,
            ask_pips: ask,
            bid_size_micros: side.bids.first().map(|b| b.size_micros),
            ask_size_micros: side.asks.first().map(|a| a.size_micros),
            depth_at_ms: Some(snap.book_at_ms),
        })
    };
    let up = book(&snap.up)?;
    let down = book(&snap.down)?;
    let Some((best_bid, best_ask)) = up.bid_pips.zip(up.ask_pips) else {
        return Ok(Vec::new());
    };
    if best_bid >= best_ask || at.saturating_add(1_000) >= market.end_ms()? {
        return Ok(Vec::new());
    }
    require(
        owner.state.windows.contains_key(&market.condition_id),
        "external Paper market",
    )?;
    // The first cross-venue baseline uses the venue's own implied midpoint.
    // The Polymarket Chainlink/Binance model is specific to its payout rule.
    let fair = i64::from(best_bid)
        .saturating_add(best_ask.into())
        .saturating_mul(50_000_000);
    let market_num = market.start_s;
    let cash = owner.state.account.free_cash()?;
    if cash <= 8_192 {
        return Ok(Vec::new());
    }
    let profile = PaperMmProfile {
        strategy: PaperMmStrategy::DualMm,
        wvm_start_ms: None,
        delta_ppt: settings.delta_ppt,
        min_maker_edge_ppt: 0,
        min_taker_edge_ppt: 0,
        base_qty_micros: settings.lot_micros,
        initial_cash_micros: settings.cash_micros,
        limits: Limits {
            market_net_micros: settings.window_net_micros,
            market_cost_micros: settings.window_cost_micros,
            total_net_micros: settings.window_net_micros,
            total_cost_micros: settings.cash_micros,
        },
    };
    let positions = owner
        .state
        .windows
        .values()
        .filter(|row| row.payout.is_none())
        .map(|row| Position {
            market: row.market.start_s,
            up_micros: row.up.shares_micros,
            down_micros: row.down.shares_micros,
            cost_micros: row.up.cost_micros.saturating_add(row.down.cost_micros),
        })
        .collect::<Vec<_>>();
    let mut reserves = Vec::new();
    let mut events = Vec::new();
    let mut id = owner.state.last_order_id;
    for (outcome, token, book) in [
        (Leg::Up, &market.up_token, up),
        (Leg::Down, &market.down_token, down),
    ] {
        let lane = PaperMmLane {
            context: Context {
                market: market_num,
                outcome,
                now_ms: at,
                fair_value_ppt: Some(fair),
                fair_value_at_ms: snap.book_at_ms,
            },
            book,
            bbo_at_ms: snap.book_at_ms,
            tick_pips: 100,
            minimum_micros: 1_000_000,
            fee_rate_ppm: 0,
            credits_micros: 0,
            elapsed_ms: at.saturating_sub(market.start_ms()?),
            taker_taken: false,
        };
        let portfolio = Portfolio {
            positions: &positions,
            reservations: &reserves,
            realized_micros: owner.state.realized_micros,
        };
        let action = paper_mm_signal(lane, profile, portfolio, PaperRole::Maker)
            .map_err(|_| Error::Invalid("external Paper quote"))?;
        let Some(action) = action else {
            continue;
        };
        // Whole shares conform to both venues' scoped market lot conventions.
        let size = action
            .size_micros
            .checked_div(1_000_000)
            .unwrap_or_default()
            .saturating_mul(1_000_000);
        if size <= 0 {
            continue;
        }
        id = add(id, 1)?;
        reserves.push(Reservation {
            id,
            market: market_num,
            outcome,
            remaining_micros: size,
            unit_cost_ppt: i64::from(action.price_pips).saturating_mul(100_000_000),
            cancel_ready_ms: None,
        });
        events.push(Event::EvidenceOrder {
            at_ms: at,
            order: OrderInput {
                id,
                token: token.clone(),
                side: Direction::Buy,
                role: Role::Maker,
                price_pips: action.price_pips,
                size_micros: size,
                fee_rate_ppm: 0,
                timing: settings.timing,
                full_taker: false,
            },
            book_prices: up
                .bid_pips
                .zip(up.ask_pips)
                .zip(down.bid_pips.zip(down.ask_pips))
                .map(|((ub, ua), (db, da))| [ub, ua, db, da]),
        });
    }
    Ok(events)
}

fn next_settlement(owner: &Owner, cursor: &mut Option<u64>, now: u64) -> Option<Market> {
    let due = owner.state.windows.values().filter(|row| {
        row.payout.is_none()
            && row
                .market
                .end_ms()
                .is_ok_and(|end| now >= end.saturating_add(2_000))
    });
    let market = due
        .clone()
        .filter(|row| cursor.is_none_or(|last| row.market.start_s > last))
        .min_by_key(|row| row.market.start_s)
        .or_else(|| due.min_by_key(|row| row.market.start_s))?
        .market
        .clone();
    *cursor = Some(market.start_s);
    Some(market)
}

fn resolution_market(market: &Market) -> Result<feeds::Market> {
    let ext = market
        .external
        .as_ref()
        .ok_or(Error::Invalid("external Paper account market"))?;
    ext.public_market(market.start_ms()?)
}

fn record_settlement(
    owner: &mut Owner,
    market: Market,
    result: feeds::Resolution,
    at: u64,
) -> Result<()> {
    apply(
        owner,
        vec![
            market_input(at, EvidenceInput::Clock),
            Event::Settlement {
                at_ms: at,
                condition_id: market.condition_id,
                payout: Payout {
                    winner: if result.yes_micros >= 500_000 {
                        Outcome::Up
                    } else {
                        Outcome::Down
                    },
                    resolved_at_ms: result.observed_at_ms,
                    evidence_sha256: hex::encode(result.evidence_hash),
                    yes_fraction_micros: Some(result.yes_micros),
                },
            },
            Event::Retire { at_ms: at },
        ],
    )
}

fn settle_one(owner: &mut Owner, cursor: &mut Option<u64>) -> Result<()> {
    if let Some(market) = next_settlement(owner, cursor, feeds::now_ms()?) {
        if let Ok(Some(result)) = feeds::resolution(
            &resolution_market(&market)?,
            std::env::var_os("OKX_PUBLIC_PROXY").as_deref(),
        ) {
            let at = result.observed_at_ms;
            record_settlement(owner, market, result, at)?;
        }
    }
    Ok(())
}

fn publish(
    owner: &Owner,
    settings: &Settings,
    status: &str,
    detail: &str,
    current: Option<&Market>,
) -> Result<()> {
    let counted = |settled| {
        owner
            .state
            .windows
            .values()
            .filter(move |row| row.payout.is_some() == settled)
            .count()
    };
    let windows = owner
        .state
        .windows
        .values()
        .filter(|row| row.fills > 0)
        .count();
    let current = current.and_then(|m| owner.state.windows.get(&m.condition_id));
    let summary = json!({
        "version":1,"venue":settings.venue,"status":status,"detail":detail,"strategy":"dual_mm",
        "estimate":"venue_book_mid","as_of_ms":feeds::now_ms()?,
        "market_data":if settings.okx_websocket {"okx_books5_trades_all"} else {"rest"},
        "execution_profile": if settings.timing.stress.is_some() { "severe" } else { "standard" },
        "cash_micros":owner.state.account.free_cash()?,"initial_cash_micros":settings.cash_micros,
        "settled_pnl_micros":owner.state.windows.values().filter_map(|row|row.settlement_micros)
            .try_fold(0i64, |total, pnl| super::money(total.checked_add(pnl)))?,
        "markets_with_fills":windows,"settled_windows":counted(true),"unsettled_windows":counted(false),
        "current":current.map(|r| json!({"id":r.market.slug,"up":r.up,"down":r.down,"fills":r.fills})),
        "settlement_fee_ppm":settings.settlement_fee_ppm,"order_lot_micros":settings.lot_micros,
    });
    let temp = settings.status_file.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec(&summary)?)?;
    fs::rename(temp, &settings.status_file)?;
    Ok(())
}

#[derive(Default)]
struct Cursor {
    market: Option<Market>,
    last: Option<(u64, u64)>,
    armed: bool,
}

impl Cursor {
    fn gap(&mut self, owner: &mut Owner, at: u64) -> Result<()> {
        if self.armed {
            if let Some(m) = &self.market {
                apply(
                    owner,
                    vec![market_input(
                        at,
                        EvidenceInput::Gap {
                            token: m.up_token.clone(),
                        },
                    )],
                )?;
            }
        }
        self.last = None;
        self.armed = false;
        Ok(())
    }

    fn evidence(
        &mut self,
        owner: &mut Owner,
        snap: &Snapshot,
        market: Market,
        trades: Vec<Trade>,
        at: u64,
    ) -> Result<bool> {
        if self
            .market
            .as_ref()
            .is_none_or(|old| old.condition_id != market.condition_id)
        {
            self.gap(owner, at)?;
            self.market = Some(market.clone());
        }
        if !owner.state.windows.contains_key(&market.condition_id) {
            if owner
                .state
                .windows
                .values()
                .any(|row| row.market.start_s == market.start_s)
            {
                self.gap(owner, at)?;
                return Ok(false);
            }
            apply(
                owner,
                vec![Event::Market {
                    at_ms: at,
                    market: market.clone(),
                }],
            )?;
        }
        let key = |row: &Trade| (row.at_ms, row.id);
        if trades.last().is_some_and(|row| row.at_ms > at) {
            self.gap(owner, at)?;
            return Ok(false);
        }
        let newest = trades.last().map(key);
        let overflow = self.last.is_some_and(|last| {
            trades.len() >= LOOKBACK_LIMIT && trades.first().is_some_and(|first| key(first) > last)
        }) || (self.armed && self.last.is_none() && trades.len() >= LOOKBACK_LIMIT);
        if overflow {
            self.gap(owner, at)?;
            self.last = newest;
            return Ok(false);
        }
        let mut events = vec![market_input(
            at,
            EvidenceInput::Depth {
                token: market.up_token.clone(),
                bids: levels(&snap.up.bids, false)?,
                asks: levels(&snap.up.asks, true)?,
            },
        )];
        if self.armed {
            for row in trades
                .into_iter()
                .filter(|trade| self.last.is_none_or(|last| key(trade) > last))
            {
                if let Some(event) = trade_input(&market, row, at)? {
                    events.push(event);
                }
            }
        }
        for batch in events.chunks(128) {
            apply(owner, batch.to_vec())?;
        }
        self.armed = true;
        self.last = newest.or(self.last);
        Ok(true)
    }
}

fn trade_input(market: &Market, row: Trade, at: u64) -> Result<Option<Event>> {
    if row.at_ms < market.start_ms()? || row.at_ms > at {
        return Ok(None);
    }
    let aggressor = match row.aggressor {
        Aggressor::Buy => Direction::Buy,
        Aggressor::Sell => Direction::Sell,
    };
    // Less aggressive rounding cannot increase executable volume.
    let pips = price(
        row.level.price_micros,
        matches!(row.aggressor, Aggressor::Sell),
    )?;
    if !(1..10_000).contains(&pips) {
        return Ok(None);
    }
    Ok(Some(market_input(
        at,
        EvidenceInput::Trade {
            token: market.up_token.clone(),
            print_id: row.id.to_string(),
            matched_ms: row.at_ms,
            aggressor,
            price_pips: pips,
            size_micros: row.level.size_micros,
        },
    )))
}

pub(super) fn serve(dir: &Path, settings: Settings) -> Result<String> {
    settings.check()?;
    let mut owner = if dir.exists() {
        Owner::load(dir)?
    } else {
        Owner::init(
            dir,
            Opening {
                version: 1,
                profile: Profile::DualMm,
                cash_micros: settings.cash_micros,
                realized_micros: 0,
                last_order_id: 0,
                positions: Vec::new(),
                rebates: None,
                daily_realized: None,
                calibration_sequence: None,
                wvm_strategy: None,
            },
        )?
    };
    require(
        matches!(owner.state.profile, Profile::DualMm)
            && owner.state.windows.values().all(|row| {
                row.market.external.as_ref().is_some_and(|market| {
                    market.venue == settings.venue
                        && market.settlement_fee_ppm == settings.settlement_fee_ppm
                })
            }),
        "external Paper owner identity",
    )?;
    // No trade received during a restart can allocate an old simulated quote.
    let at = feeds::now_ms()?;
    let interrupted: Vec<_> = owner
        .state
        .windows
        .values()
        .filter(|row| row.payout.is_none())
        .map(|row| {
            market_input(
                at,
                EvidenceInput::Gap {
                    token: row.market.up_token.clone(),
                },
            )
        })
        .collect();
    for batch in interrupted.chunks(128) {
        apply(&mut owner, batch.to_vec())?;
    }
    if settings.okx_websocket {
        return okx::serve(&mut owner, &settings);
    }
    let mut cursor = Cursor::default();
    let mut settlement_cursor = None;
    loop {
        owner.stop.check()?;
        settle_one(&mut owner, &mut settlement_cursor)?;
        let snapshot = match settings.venue {
            Venue::Okx => feeds::okx(std::env::var_os("OKX_PUBLIC_PROXY").as_deref()),
            Venue::Hyperliquid => feeds::hyperliquid(),
        };
        let mut status = "observing";
        let mut detail = "market_unavailable";
        if let Ok(Some(snap)) = snapshot {
            let trades = feeds::recent_trades(
                &snap.market,
                std::env::var_os("OKX_PUBLIC_PROXY").as_deref(),
            );
            let at = feeds::now_ms()?;
            if let (Ok(trades), Ok(market)) = (
                trades,
                ExternalMarket::bind(&snap.market, settings.settlement_fee_ppm),
            ) {
                if at < market.end_ms()?
                    && at >= market.start_ms()?
                    && at.saturating_sub(snap.book_at_ms) <= STALE_MS
                    && !snap.up.bids.is_empty()
                    && !snap.up.asks.is_empty()
                {
                    if cursor.evidence(&mut owner, &snap, market.clone(), trades, at)? {
                        status = "running";
                        detail = "market_mid_maker";
                        if owner
                            .state
                            .account
                            .orders()
                            .values()
                            .all(|row| row.terminal())
                        {
                            let orders = quote(&owner, &market, &settings, &snap, at)?;
                            apply(&mut owner, orders)?;
                        }
                    } else {
                        detail = "trade_history_gap";
                    }
                } else {
                    cursor.gap(&mut owner, at)?;
                    detail = "stale_or_inactive_book";
                }
            } else {
                cursor.gap(&mut owner, at)?;
                detail = "trade_or_market_identity_unavailable";
            }
        } else {
            cursor.gap(&mut owner, feeds::now_ms()?)?;
        }
        publish(&owner, &settings, status, detail, cursor.market.as_ref())?;
        std::thread::sleep(Duration::from_millis(750));
    }
}
