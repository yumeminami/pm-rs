//! Candidate Paper matching. The same journal owns reservations, market inputs,
//! queue state and executions. Only explicit trade evidence can fill a Maker.
use super::{add, token, Profile, State};
use crate::{
    account::{ExecutionFact, Record},
    calibrated_replay::{ceil, Direction, Pending, Role},
    require, Error, Result,
};
use pm_ledger::{Evidence, Execution, ExecutionKey, Settlement};
use pm_oms::{
    sim::{self, CalibratedOrder, CalibratedSample, Fill, Matcher, Model},
    strategy::{Book, Outcome, PaperAction, PaperRole},
    OrderEvent, OrderState,
};
use pm_risk::OrderRisk;
use pm_types::{
    DepthBook, InstrumentId, Intent, IntentId, Micros, OrderType, Price, Qty, Side, UnixSeconds,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const MAX_PRINTS_PER_MARKET: usize = 65_536;
const MAX_BOOK_AGE_MS: u64 = 2_000;
const STRESS_BOOK_AGE_MS: u64 = 750;
const STRESS_ARRIVAL_MS: u64 = 2_000;
const STRESS_CANCEL_MS: u64 = 1_500;
const STRESS_TAKER_DEPTH_MULTIPLE: i64 = 8;
const STRESS_FEE_PPM: i128 = 20_000;
// Per-execution integer rounding, using the same ceiling cushion as paired Paper.
const ROUNDING_CUSHION: i64 = 8_192;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Timing {
    pub arrival_ms: u64,
    pub maker_lifetime_ms: u64,
    pub cancel_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stress: Option<Stress>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in super::super) enum Stress {
    Severe,
}

impl Timing {
    fn arrival_delay(self) -> u64 {
        if self.stress.is_some() {
            self.arrival_ms.max(STRESS_ARRIVAL_MS)
        } else {
            self.arrival_ms
        }
    }

    fn cancel_delay(self) -> u64 {
        if self.stress.is_some() {
            self.cancel_ms.max(STRESS_CANCEL_MS)
        } else {
            self.cancel_ms
        }
    }

    pub(in super::super) fn check(self) -> Result<()> {
        require(
            (1..=10_000).contains(&self.arrival_ms)
                && (1..=60_000).contains(&self.maker_lifetime_ms)
                && (1..=10_000).contains(&self.cancel_ms),
            "paper matching timing",
        )
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OrderInput {
    pub id: u64,
    pub token: String,
    pub side: Direction,
    pub role: Role,
    pub price_pips: u32,
    pub size_micros: i64,
    pub fee_rate_ppm: u32,
    pub timing: Timing,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_taker: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(in super::super) enum EvidenceInput {
    Depth {
        token: String,
        bids: Vec<(u32, i64)>,
        asks: Vec<(u32, i64)>,
    },
    // An already-normalized print. A mirrored Up/Down view must not get a
    // second ID. Distinct fills inside one transaction retain distinct IDs.
    Trade {
        token: String,
        print_id: String,
        matched_ms: u64,
        aggressor: Direction,
        price_pips: u32,
        size_micros: i64,
    },
    Gap {
        token: String,
    },
    Cancel {
        id: u64,
    },
    Clock,
}

#[derive(Clone, Copy, Serialize)]
struct Schedule {
    #[serde(serialize_with = "serialize_instrument")]
    instrument: InstrumentId,
    #[serde(skip_serializing_if = "Option::is_none")]
    mirrored_book: Option<[u8; 32]>,
    arrival: u64,
    end: u64,
    cancel: u64,
    cancel_delay: u64,
    arrived: bool,
    fills: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    stress: Option<Stress>,
}

impl Schedule {
    fn book(self) -> Result<InstrumentId> {
        self.mirrored_book
            .map(InstrumentId::new)
            .transpose()
            .map(|book| book.unwrap_or(self.instrument))
            .map_err(Into::into)
    }
}

#[derive(Clone)]
struct Venue {
    matcher: Matcher,
    depth_at: Option<u64>,
}

impl Default for Venue {
    fn default() -> Self {
        Self {
            matcher: Matcher::new(Model::Conservative),
            depth_at: None,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Matching {
    venues: BTreeMap<InstrumentId, Venue>,
    scheduled: BTreeMap<u64, Schedule>,
    prints: BTreeMap<String, BTreeMap<String, [u8; 32]>>,
    print_digest: [u8; 32],
    active: bool,
}

impl Matching {
    pub(super) fn enabled(&self) -> bool {
        self.active
    }

    pub(super) fn view(&self) -> Result<Option<Value>> {
        if !self.active {
            return Ok(None);
        }
        let venue = self
            .venues
            .iter()
            .map(|(token, venue)| {
                let bytes = venue.matcher.state_bytes().map_err(matcher_error)?;
                Ok(json!({"token": token.bytes(), "depth_at_ms": venue.depth_at, "sha256": pm_codec::sha256(&bytes)}))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(json!({
            "profile": "visible_queue",
            "venue": venue,
            "scheduled": self.scheduled,
            "prints_sha256": self.print_digest,
        })))
    }

    pub(super) fn settle(&mut self, condition: &str, up: InstrumentId, down: InstrumentId) {
        self.venues.remove(&up);
        self.venues.remove(&down);
        self.prints.remove(condition);
    }
}

fn serialize_instrument<S: serde::Serializer>(
    id: &InstrumentId,
    serializer: S,
) -> core::result::Result<S::Ok, S::Error> {
    id.bytes().serialize(serializer)
}

fn matcher_error(_: sim::Error) -> Error {
    Error::Invalid("paper public evidence matcher")
}

fn stress_surcharge(shares: i64, stress: Option<Stress>) -> Result<i64> {
    if stress.is_none() {
        return Ok(0);
    }
    ceil(
        i128::from(shares)
            .checked_mul(STRESS_FEE_PPM)
            .ok_or(Error::Invalid("paper stress fee"))?,
        1_000_000,
    )
}

fn direction(value: Direction) -> Side {
    match value {
        Direction::Buy => Side::Buy,
        Direction::Sell => Side::Sell,
    }
}

impl State {
    fn enable_evidence(&mut self) -> Result<()> {
        require(
            matches!(self.profile, Profile::DualMm | Profile::Wvm),
            "paper evidence profile",
        )?;
        require(
            self.evidence.active || self.account.orders().values().all(Record::terminal),
            "paper evidence requires no pending legacy order",
        )?;
        self.evidence.active = true;
        Ok(())
    }

    pub(super) fn reserve_evidence(
        &mut self,
        order: OrderInput,
        book_prices: Option<[u32; 4]>,
    ) -> Result<Value> {
        order.timing.check()?;
        self.enable_evidence()?;
        require(
            order.id > self.last_order_id
                && order.fee_rate_ppm <= 1_000_000
                && (1..10_000).contains(&order.price_pips),
            "paper evidence order",
        )?;
        let side = direction(order.side);
        require(
            side == Side::Buy,
            "paper evidence only supports Dual MM and WVM buys",
        )?;
        let instrument = token(&order.token)?;
        let (condition, outcome) = self
            .instruments
            .get(&instrument)
            .ok_or(Error::Invalid("paper evidence instrument"))?;
        let market = &self
            .windows
            .get(condition)
            .ok_or(Error::Invalid("paper evidence window"))?
            .market;
        let mirrored_book = if market.external.is_some() && *outcome == super::Outcome::Down {
            Some(token(&market.up_token)?.bytes())
        } else {
            None
        };
        let end = market.end_ms()?;
        let at = self.now_ms;
        require(
            at >= market.start_ms()? && at < end,
            "paper evidence order window",
        )?;
        let maker = matches!(order.role, Role::Maker);
        require(
            !maker || !order.full_taker,
            "paper maker has taker order type",
        )?;
        let arrival_delay = order.timing.arrival_delay();
        let cancel_delay = order.timing.cancel_delay();
        let stress = order.timing.stress;
        let arrival = add(at, arrival_delay)?;
        let cancel = if maker {
            add(add(arrival, order.timing.maker_lifetime_ms)?, cancel_delay)?.min(end)
        } else {
            end
        };
        let rate = if maker { 0 } else { order.fee_rate_ppm };
        let price = Price::new(order.price_pips);
        let size = Qty::new(order.size_micros)?;
        let intent = Intent::new(
            IntentId::new(order.id)?,
            instrument,
            side,
            price,
            size,
            if maker {
                OrderType::Gtd
            } else if order.full_taker || stress.is_some() {
                OrderType::Fok
            } else {
                OrderType::Fak
            },
            UnixSeconds::new(if maker { end.div_ceil(1000) } else { 0 }),
        )?;
        let principal = sim::collateral(price, order.size_micros, true).map_err(matcher_error)?;
        let max_fee = ceil(
            i128::from(order.size_micros)
                .checked_mul(rate.into())
                .ok_or(Error::Invalid("paper evidence fee cap"))?,
            4_000_000,
        )?;
        let stress_fee = stress_surcharge(order.size_micros, stress)?;
        let cap = principal
            .checked_add(stress_fee)
            .and_then(|v| v.checked_add(max_fee))
            .and_then(|v| v.checked_add(ROUNDING_CUSHION))
            .ok_or(Error::Invalid("paper evidence cash cap"))?;
        self.last_order_id = order.id;
        if cap > self.account.free_cash()? {
            return Ok(json!({"status":"insufficient_funds","id":order.id}));
        }
        // The account's common order context records role and fee. Its legacy
        // sampler is never polled for these intents.
        let simulator = CalibratedOrder::new(
            PaperAction {
                outcome: Outcome::Up,
                side,
                price_pips: order.price_pips,
                size_micros: order.size_micros,
                role: if maker {
                    PaperRole::Maker
                } else {
                    PaperRole::Taker
                },
                reason: "market_evidence",
            },
            Book::default(),
            at,
            end,
            maker.then_some(CalibratedSample {
                recorded_size_micros: order.size_micros,
                recorded_fill_micros: 0,
                delay_ms: arrival_delay,
                fractional_delay_ms: false,
                refused: false,
            }),
        )
        .map_err(matcher_error)?;
        self.account.insert(Record::new(
            OrderRisk::cash_ceiling(intent, Micros::new(cap))?,
            Pending {
                simulator,
                #[cfg(all(unix, feature = "strategy"))]
                submitted_ms: at,
                fee_rate_ppm: rate,
                nominal_fee_rate_ppm: order.fee_rate_ppm,
                full_taker: order.full_taker,
            },
        )?)?;
        self.evidence.scheduled.insert(
            order.id,
            Schedule {
                instrument,
                mirrored_book,
                arrival,
                end,
                cancel,
                cancel_delay,
                arrived: false,
                fills: 0,
                stress,
            },
        );
        if let Some(prices) = book_prices {
            self.pending_prices.insert(order.id, prices);
        }
        Ok(json!({"status":"pending","id":order.id,"due_ms":arrival}))
    }

    fn close_evidence(&mut self, id: u64, reason: &str) -> Result<Value> {
        let schedule = self
            .evidence
            .scheduled
            .remove(&id)
            .ok_or(Error::Invalid("paper evidence schedule"))?;
        let instrument = schedule.book()?;
        if let Some(venue) = self.evidence.venues.get_mut(&instrument) {
            let intent = IntentId::new(id)?;
            if venue.matcher.order(intent).is_some() {
                venue.matcher.cancel(intent).map_err(matcher_error)?;
                // No older scheduled order can be inserted through this bound.
                let through = self
                    .evidence
                    .scheduled
                    .iter()
                    .filter(|(_, s)| s.book().is_ok_and(|book| book == instrument) && !s.arrived)
                    .map(|(&id, _)| id.saturating_sub(1))
                    .min()
                    .unwrap_or(self.last_order_id);
                venue
                    .matcher
                    .retire_terminal_through(through)
                    .map_err(matcher_error)?;
            }
        }
        let row = self
            .account
            .order_mut(&id)
            .ok_or(Error::Invalid("paper evidence close owner"))?;
        if row.state() != OrderState::Matched {
            row.cancel_confirmed()?;
        }
        self.pending_prices.remove(&id);
        Ok(json!({"status":"terminal","reason":reason,"id":id,"matched_micros":row.matched()}))
    }

    fn book_evidence_fill(&mut self, fill: Fill) -> Result<Value> {
        let id = fill.id.get();
        let schedule = self
            .evidence
            .scheduled
            .get_mut(&id)
            .ok_or(Error::Invalid("paper evidence fill schedule"))?;
        schedule.fills = add(schedule.fills, 1)?;
        let instrument = schedule.instrument;
        let stress = schedule.stress;
        let price_pips = if schedule.mirrored_book.is_some() {
            10_000u32.saturating_sub(fill.price.pips())
        } else {
            fill.price.pips()
        };
        let cash =
            sim::collateral(Price::new(price_pips), fill.shares, true).map_err(matcher_error)?;
        let key = ExecutionKey::new(
            fill.id,
            format!("market-evidence-{}", schedule.fills).as_bytes(),
        )?;
        let row = self
            .account
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("paper evidence fill owner"))?;
        let rate = i128::from(row.fee_rate_ppm);
        let p = i128::from(price_pips);
        let fee = ceil(
            i128::from(fill.shares)
                .checked_mul(rate)
                .and_then(|n| n.checked_mul(p))
                .and_then(|n| n.checked_mul(10_000i128.saturating_sub(p)))
                .ok_or(Error::Invalid("paper evidence fee"))?,
            100_000_000_000_000,
        )?;
        let matched = super::money(row.matched().checked_add(fill.shares))?;
        let surcharge = super::money(
            stress_surcharge(matched, stress)?
                .checked_sub(stress_surcharge(row.matched(), stress)?),
        )?;
        let fee = super::money(fee.checked_add(surcharge))?;
        let size = Qty::new(fill.shares)?;
        self.account.observe(ExecutionFact {
            instrument,
            key,
            execution: Execution::new(
                Side::Buy,
                Micros::new(cash),
                size,
                Micros::new(fee),
                Micros::new(0),
            )?,
            state: Settlement::Final,
            evidence: Evidence::Direct,
        })?;
        let row = self
            .account
            .order_mut(&id)
            .ok_or(Error::Invalid("paper evidence fill owner"))?;
        let state = if matched == row.core().risk().intent().signed_shares().micros() {
            OrderState::Matched
        } else {
            OrderState::PartiallyFilled
        };
        row.observe_state(state, matched, true)?;
        let mut earned = self
            .fill(fill.id, instrument, price_pips, key, stress.is_none())?
            .unwrap_or_default();
        let (condition, _) = self
            .instruments
            .get(&instrument)
            .ok_or(Error::Invalid("paper evidence fill instrument"))?;
        let window = self
            .windows
            .get_mut(condition)
            .ok_or(Error::Invalid("paper evidence fill market"))?;
        if fill.maker
            && stress.is_none()
            && window
                .market
                .external
                .as_ref()
                .is_some_and(|m| m.venue == pm_feeds::outcome_venues::Venue::Okx)
        {
            let numerator = i128::from(fill.shares)
                .checked_mul(9_000)
                .and_then(|n| n.checked_mul(p))
                .and_then(|n| n.checked_mul(10_000i128.saturating_sub(p)))
                .ok_or(Error::Invalid("OKX Paper maker rebate"))?;
            let rebate = i64::try_from(
                numerator
                    .checked_div(100_000_000_000_000)
                    .ok_or(Error::Invalid("OKX Paper maker rebate"))?,
            )
            .map_err(|_| Error::Invalid("OKX Paper maker rebate"))?;
            if rebate > 0 {
                self.account.credit_cash(Micros::new(rebate))?;
                window.realized_micros = super::money(window.realized_micros.checked_add(rebate))?;
                self.realized_micros = super::money(self.realized_micros.checked_add(rebate))?;
                earned = super::money(earned.checked_add(rebate))?;
            }
        }
        Ok(
            json!({"status":"fill","id":id,"price_pips":price_pips,"filled_micros":fill.shares,
            "fee_micros":fee,"maker":fill.maker,"rebate_micros":earned}),
        )
    }

    fn arrive_evidence(&mut self, id: u64, ready: u64, reports: &mut Vec<Value>) -> Result<()> {
        let schedule = self
            .evidence
            .scheduled
            .get_mut(&id)
            .ok_or(Error::Invalid("paper evidence arrival schedule"))?;
        let book = schedule.book()?;
        let stress = schedule.stress.is_some();
        let max_book_age = if stress {
            STRESS_BOOK_AGE_MS
        } else {
            MAX_BOOK_AGE_MS
        };
        let found = self.evidence.venues.get_mut(&book);
        let Some(venue) = found.filter(|venue| {
            venue
                .depth_at
                .is_some_and(|at| ready.checked_sub(at).is_some_and(|age| age <= max_book_age))
        }) else {
            reports.push(self.close_evidence(id, "arrival_depth_unavailable")?);
            return Ok(());
        };
        let row = self
            .account
            .order_mut(&id)
            .ok_or(Error::Invalid("paper evidence arrival owner"))?;
        let intent = row.core().risk().intent();
        let intent = if schedule.mirrored_book.is_some() {
            Intent::new(
                intent.id(),
                book,
                Side::Sell,
                Price::new(10_000u32.saturating_sub(intent.price().pips())),
                intent.signed_shares(),
                intent.order_type(),
                intent.expiration(),
            )?
        } else {
            intent
        };
        let maker = intent.order_type() == OrderType::Gtd;
        let size = intent.signed_shares();
        if stress
            && !maker
            && venue
                .matcher
                .executable_depth(intent.side(), intent.price())
                < size.micros().saturating_mul(STRESS_TAKER_DEPTH_MULTIPLE)
        {
            reports.push(self.close_evidence(id, "stress_insufficient_depth")?);
            return Ok(());
        }
        let result = if stress && maker {
            venue.matcher.submit_maker_with_queue(intent, ready, size)
        } else {
            venue.matcher.submit_at(intent, maker, ready)
        };
        let fills = match result {
            Ok(fills) => fills,
            Err(error @ (sim::Error::PostOnly | sim::Error::SelfCross)) => {
                let reason = if error == sim::Error::PostOnly {
                    "post_only_cross"
                } else {
                    "self_cross"
                };
                reports.push(self.close_evidence(id, reason)?);
                return Ok(());
            }
            Err(error) => return Err(matcher_error(error)),
        };
        schedule.arrived = true;
        row.transition(OrderEvent::PlaceAccepted)?;
        row.observe_state(OrderState::Live, 0, true)?;
        reports.push(json!({"status":"accepted","id":id,"arrival_ms":ready}));
        for fill in fills {
            reports.push(self.book_evidence_fill(fill)?);
        }
        if !maker {
            reports.push(self.close_evidence(id, "taker_terminal")?);
        }
        Ok(())
    }

    fn advance_matching(&mut self, until: u64, reports: &mut Vec<Value>) -> Result<()> {
        while let Some((ready, arrival, id)) = self
            .evidence
            .scheduled
            .iter()
            .map(|(&id, s)| {
                if !s.arrived && s.arrival < s.cancel {
                    (s.arrival, true, id)
                } else {
                    (s.cancel, false, id)
                }
            })
            .filter(|(ready, _, _)| *ready <= until)
            .min()
        {
            if arrival {
                self.arrive_evidence(id, ready, reports)?;
            } else {
                let schedule = self
                    .evidence
                    .scheduled
                    .get(&id)
                    .ok_or(Error::Invalid("paper evidence expiry schedule"))?;
                let reason = if ready == schedule.end {
                    "expired"
                } else {
                    "canceled"
                };
                reports.push(self.close_evidence(id, reason)?);
            }
        }
        Ok(())
    }

    fn canonical_evidence(&self, instrument: InstrumentId) -> Result<()> {
        let (condition, outcome) = self
            .instruments
            .get(&instrument)
            .ok_or(Error::Invalid("paper market evidence instrument"))?;
        let window = self
            .windows
            .get(condition)
            .ok_or(Error::Invalid("paper market evidence window"))?;
        require(
            window.market.external.is_none() || *outcome == super::Outcome::Up,
            "external Paper evidence must use the single Yes book",
        )
    }

    pub(super) fn apply_evidence(&mut self, input: EvidenceInput) -> Result<Value> {
        self.enable_evidence()?;
        let now = self.now_ms;
        let mut reports = Vec::new();
        self.advance_matching(now.saturating_sub(1), &mut reports)?;
        match input {
            EvidenceInput::Depth {
                ref token,
                ref bids,
                ref asks,
            } => {
                let id = super::token(token)?;
                self.canonical_evidence(id)?;
                let levels = |rows: &[(u32, i64)]| -> Result<Vec<_>> {
                    require(rows.len() <= pm_types::BOOK_SIDE_LIMIT, "paper depth bound")?;
                    rows.iter()
                        .map(|&(price, size)| Ok((Price::new(price), Qty::new(size)?)))
                        .collect()
                };
                let mut book = DepthBook::default();
                book.snapshot(now, &levels(bids)?, &levels(asks)?)
                    .map_err(|_| Error::Invalid("paper evidence book snapshot"))?;
                let venue = self.evidence.venues.entry(id).or_default();
                venue.matcher.observe(&book).map_err(matcher_error)?;
                venue.depth_at = Some(now);
            }
            EvidenceInput::Gap { ref token } => {
                let instrument = super::token(token)?;
                self.canonical_evidence(instrument)?;
                self.evidence.venues.remove(&instrument);
                let canceled = self
                    .evidence
                    .scheduled
                    .iter()
                    .filter(|(_, scheduled)| scheduled.book().is_ok_and(|book| book == instrument))
                    .map(|(&id, _)| id)
                    .collect::<Vec<_>>();
                for id in canceled {
                    reports.push(self.close_evidence(id, "market_data_gap")?);
                }
            }
            EvidenceInput::Cancel { id } => {
                if let Some(schedule) = self.evidence.scheduled.get_mut(&id) {
                    schedule.cancel = schedule.cancel.min(add(now, schedule.cancel_delay)?);
                } else {
                    require(
                        self.account.orders().get(&id).is_some_and(Record::terminal),
                        "paper evidence cancel order",
                    )?;
                }
            }
            EvidenceInput::Trade { .. } | EvidenceInput::Clock => {}
        }
        self.advance_matching(now, &mut reports)?;
        if let EvidenceInput::Trade {
            token,
            print_id,
            matched_ms,
            aggressor,
            price_pips,
            size_micros,
        } = input
        {
            let instrument = super::token(&token)?;
            self.canonical_evidence(instrument)?;
            let (condition, _) = self
                .instruments
                .get(&instrument)
                .ok_or(Error::Invalid("paper evidence trade instrument"))?;
            require(
                !print_id.is_empty()
                    && print_id.len() <= 128
                    && print_id.bytes().all(|b| b.is_ascii_graphic())
                    && matched_ms > 0
                    && matched_ms <= now
                    && (1..10_000).contains(&price_pips)
                    && size_micros > 0,
                "paper evidence trade",
            )?;
            let window = self
                .windows
                .get(condition)
                .ok_or(Error::Invalid("paper evidence trade market"))?;
            if matched_ms < window.market.start_ms()? || now >= window.market.end_ms()? {
                return Ok(json!({"status":"outside_trade_window","reports":reports}));
            }
            let digest = super::hash(&(
                instrument.bytes(),
                matched_ms,
                aggressor,
                price_pips,
                size_micros,
            ))?;
            let prints = self.evidence.prints.entry(condition.clone()).or_default();
            if let Some(old) = prints.get(&print_id) {
                require(*old == digest, "paper trade identity changed")?;
                return Ok(json!({"status":"duplicate_trade","reports":reports}));
            }
            require(
                prints.len() < MAX_PRINTS_PER_MARKET,
                "paper trade retention bound",
            )?;
            self.evidence.print_digest =
                super::hash(&(self.evidence.print_digest, &print_id, digest))?;
            prints.insert(print_id, digest);
            if let Some(venue) = self.evidence.venues.get_mut(&instrument) {
                let fills = venue
                    .matcher
                    .trade_at(
                        direction(aggressor),
                        Price::new(price_pips),
                        size_micros,
                        matched_ms,
                    )
                    .map_err(matcher_error)?;
                for fill in fills {
                    reports.push(self.book_evidence_fill(fill)?);
                    let row = self.account.orders().get(&fill.id.get());
                    if row.is_some_and(|row| row.state() == OrderState::Matched) {
                        reports.push(self.close_evidence(fill.id.get(), "filled")?);
                    }
                }
            }
        }
        Ok(json!({"status":"market_evidence","reports":reports}))
    }
}
