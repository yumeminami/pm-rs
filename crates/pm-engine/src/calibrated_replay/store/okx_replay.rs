//! Read-only Dashboard view of the OKX Paper account. The journal owner remains
//! the only writer. Lifecycle events come from the same replay as ledger recovery.
use super::{decode, replay_batch, Event, Outcome, Record, State, BATCH, OPEN, SEGMENT_START};
use crate::{require, Error, Result};
use pm_codec::{decode_at, DecodeError};
use pm_feeds::outcome_venues::Venue;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
    time::Duration,
};

const WINDOW_MS: u64 = 300_000;
const WINDOWS: usize = 96;
const ORDER_LIMIT: usize = 2048;
const MAX_READ: u64 = 4 * 1024 * 1024;
const REFRESH: Duration = Duration::from_millis(750);

#[derive(Serialize)]
struct Order {
    outcome: Outcome,
    side: super::super::Direction,
    role: super::Role,
    submitted_ms: u64,
    limit_pips: u32,
    requested_micros: i64,
    accepted_ms: Option<u64>,
    terminal_ms: Option<u64>,
    terminal_reason: Option<String>,
    matched_micros: i64,
}

#[derive(Serialize)]
struct Fill {
    id: u64,
    at_ms: u64,
    price_pips: u64,
    size_micros: i64,
    fee_micros: i64,
    maker: bool,
}

#[derive(Serialize)]
struct Summary {
    start_s: u64,
    market: String,
    winner: Option<Outcome>,
    pnl_micros: Option<i64>,
    last_at_ms: u64,
}

#[derive(Serialize)]
struct Scenario {
    at_ms: u64,
    up_pnl_micros: i64,
    down_pnl_micros: i64,
}

#[derive(Serialize)]
struct Window {
    #[serde(flatten)]
    summary: Summary,
    #[serde(skip)]
    condition_id: String,
    // One canonical Yes book. Down mid is its complement.
    quotes: Vec<(u64, Option<u32>)>,
    orders: BTreeMap<u64, Order>,
    fills: Vec<Fill>,
    scenarios: Vec<Scenario>,
    scenarios_truncated: bool,
    truncated: bool,
}

impl Window {
    fn scenario(&mut self, at_ms: u64, state: &State) -> Result<()> {
        let ledger = state
            .windows
            .get(&self.condition_id)
            .ok_or(Error::Invalid("OKX Paper replay scenario window"))?;
        // OKX pays 1 USDT per winning share and charges zero settlement fee.
        // Use the ledger's exact cost basis and booked realized cash (including rebates).
        let net_cash = super::money(
            ledger
                .realized_micros
                .checked_sub(ledger.up.cost_micros)
                .and_then(|cash| cash.checked_sub(ledger.down.cost_micros)),
        )?;
        let point = Scenario {
            at_ms: at_ms.min(super::add(
                self.summary.start_s.saturating_mul(1000),
                WINDOW_MS,
            )?),
            up_pnl_micros: super::money(net_cash.checked_add(ledger.up.shares_micros))?,
            down_pnl_micros: super::money(net_cash.checked_add(ledger.down.shares_micros))?,
        };
        if self.scenarios_truncated {
            return Ok(());
        }
        if let Some(last) = self
            .scenarios
            .last_mut()
            .filter(|last| last.at_ms == point.at_ms)
        {
            *last = point;
        } else if self.scenarios.len() < ORDER_LIMIT {
            self.scenarios.push(point);
        } else {
            self.scenarios_truncated = true;
        }
        Ok(())
    }

    fn quote(&mut self, at_ms: u64, mid: Option<u32>) {
        let start = self.summary.start_s.saturating_mul(1000);
        if !(start..=start.saturating_add(WINDOW_MS)).contains(&at_ms) {
            return;
        }
        // Preserve both sides of gaps. Coalesce depth samples into 250ms bins.
        let bucket = at_ms.saturating_sub(start) / 250;
        if let Some((last, price)) = self.quotes.last_mut() {
            if price.is_none() && mid.is_none() {
                return;
            }
            if last.saturating_sub(start) / 250 == bucket && price.is_some() && mid.is_some() {
                (*last, *price) = (at_ms, mid);
                return;
            }
        }
        if self.quotes.len() < ORDER_LIMIT {
            self.quotes.push((at_ms, mid));
        } else {
            self.truncated = true;
        }
    }
}

#[derive(Default)]
struct Projection {
    windows: BTreeMap<u64, Window>,
    instruments: BTreeMap<String, (u64, Outcome)>,
    conditions: BTreeMap<String, u64>,
    order_windows: BTreeMap<u64, u64>,
    dirty: BTreeSet<u64>,
    removed: BTreeSet<u64>,
}

fn number(report: &Value, field: &str) -> Result<u64> {
    report[field]
        .as_u64()
        .ok_or(Error::Invalid("OKX Paper lifecycle report value"))
}

fn amount(report: &Value, field: &str) -> Result<i64> {
    report[field]
        .as_i64()
        .ok_or(Error::Invalid("OKX Paper lifecycle report amount"))
}

impl Projection {
    fn window(&mut self, start: u64, at: u64) -> Option<&mut Window> {
        let window = self.windows.get_mut(&start)?;
        window.summary.last_at_ms = window.summary.last_at_ms.max(at);
        self.dirty.insert(start);
        Some(window)
    }

    fn register(&mut self, market: &super::Market, at: u64) -> Result<()> {
        let external = market
            .external
            .as_ref()
            .filter(|external| external.venue == Venue::Okx)
            .ok_or(Error::Invalid("OKX Paper replay requires an OKX journal"))?;
        let start = market.start_s;
        self.instruments
            .insert(market.up_token.clone(), (start, Outcome::Up));
        self.instruments
            .insert(market.down_token.clone(), (start, Outcome::Down));
        self.conditions.insert(market.condition_id.clone(), start);
        self.windows.entry(start).or_insert_with(|| Window {
            summary: Summary {
                start_s: start,
                market: external.id.clone(),
                winner: None,
                pnl_micros: None,
                last_at_ms: at,
            },
            condition_id: market.condition_id.clone(),
            quotes: Vec::new(),
            orders: BTreeMap::new(),
            fills: Vec::new(),
            scenarios: Vec::new(),
            scenarios_truncated: false,
            truncated: false,
        });
        self.dirty.insert(start);
        if self.windows.len() > WINDOWS {
            if let Some((old, _)) = self.windows.pop_first() {
                self.instruments.retain(|_, (start, _)| *start != old);
                self.conditions.retain(|_, start| *start != old);
                self.order_windows.retain(|_, start| *start != old);
                if !self.dirty.remove(&old) {
                    self.removed.insert(old);
                }
            }
        }
        Ok(())
    }

    fn report(&mut self, at: u64, report: &Value) -> Result<()> {
        let id = number(report, "id")?;
        let Some(start) = self.order_windows.get(&id).copied() else {
            return Ok(());
        };
        let Some(window) = self.window(start, at) else {
            return Ok(());
        };
        let Some(order) = window.orders.get_mut(&id) else {
            return Ok(());
        };
        match report["status"].as_str() {
            Some("accepted") => order.accepted_ms = Some(number(report, "arrival_ms")?),
            Some("fill") => {
                let filled = amount(report, "filled_micros")?;
                order.matched_micros = super::money(order.matched_micros.checked_add(filled))?;
                if window.fills.len() < ORDER_LIMIT {
                    window.fills.push(Fill {
                        id,
                        at_ms: at,
                        price_pips: number(report, "price_pips")?,
                        size_micros: filled,
                        fee_micros: amount(report, "fee_micros")?,
                        maker: report["maker"]
                            .as_bool()
                            .ok_or(Error::Invalid("OKX Paper replay fill role"))?,
                    });
                } else {
                    window.truncated = true;
                }
            }
            Some("terminal") => {
                require(
                    order.matched_micros == amount(report, "matched_micros")?,
                    "OKX Paper replay terminal matched quantity",
                )?;
                order.terminal_ms = Some(at);
                order.terminal_reason = Some(
                    report["reason"]
                        .as_str()
                        .ok_or(Error::Invalid("OKX Paper replay terminal reason"))?
                        .to_owned(),
                );
            }
            _ => return Err(Error::Invalid("OKX Paper replay order status")),
        }
        Ok(())
    }

    fn observe(&mut self, event: &Event, result: &Value, state: &State) -> Result<()> {
        use super::execution_evidence::EvidenceInput;
        let at = event.time();
        match event {
            Event::Market { market, .. } => self.register(market, at)?,
            Event::EvidenceOrder { order, .. } => {
                if let Some((start, outcome)) = self.instruments.get(&order.token).copied() {
                    self.order_windows.insert(order.id, start);
                    if let Some(window) = self.window(start, at) {
                        if window.orders.len() >= ORDER_LIMIT {
                            window.truncated = true;
                        } else {
                            let rejected = result["status"]
                                .as_str()
                                .filter(|status| *status != "pending");
                            window.orders.insert(
                                order.id,
                                Order {
                                    outcome,
                                    side: order.side,
                                    role: order.role,
                                    submitted_ms: at,
                                    limit_pips: order.price_pips,
                                    requested_micros: order.size_micros,
                                    accepted_ms: None,
                                    terminal_ms: rejected.map(|_| at),
                                    terminal_reason: rejected.map(str::to_owned),
                                    matched_micros: 0,
                                },
                            );
                        }
                    }
                }
            }
            Event::MarketEvidence { input, .. } => {
                let quote = match input {
                    EvidenceInput::Depth { token, bids, asks } => Some((
                        token,
                        bids.first()
                            .zip(asks.first())
                            .map(|(bid, ask)| bid.0.midpoint(ask.0)),
                    )),
                    EvidenceInput::Gap { token } => Some((token, None)),
                    _ => None,
                };
                if let Some((token, mid)) = quote {
                    if let Some((start, _)) = self.instruments.get(token).copied() {
                        if let Some(window) = self.window(start, at) {
                            window.quote(at, mid);
                        }
                    }
                }
                if let Some(reports) = result["reports"].as_array() {
                    let mut filled_windows = BTreeSet::new();
                    for report in reports {
                        self.report(at, report)?;
                        if report["status"] == "fill" {
                            if let Some(start) = self.order_windows.get(&number(report, "id")?) {
                                filled_windows.insert(*start);
                            }
                        }
                    }
                    for start in filled_windows {
                        if let Some(window) = self.window(start, at) {
                            window.scenario(at, state)?;
                        }
                    }
                }
            }
            Event::Settlement {
                condition_id,
                payout,
                ..
            } => {
                if let Some(start) = self.conditions.get(condition_id).copied() {
                    if let Some(window) = self.window(start, at) {
                        window.summary.winner = Some(payout.winner);
                        window.summary.pnl_micros = Some(amount(result, "net_pnl_micros")?);
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn publish(&mut self, out: &Path, sequence: u64) -> Result<()> {
        for start in std::mem::take(&mut self.dirty) {
            if let Some(window) = self.windows.get(&start) {
                publish(out, &format!("{start}.json"), window)?;
            }
        }
        let windows: Vec<_> = self
            .windows
            .values()
            .rev()
            .map(|window| &window.summary)
            .collect();
        publish(
            out,
            "index.json",
            &json!({"sequence": sequence, "windows": windows}),
        )?;
        for start in std::mem::take(&mut self.removed) {
            let path = out.join(format!("{start}.json"));
            if let Err(error) = fs::remove_file(path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }
}

fn publish(out: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let temp = out.join(format!(".{name}.tmp"));
    serde_json::to_writer(File::create(&temp)?, value)?;
    fs::rename(temp, out.join(name))?;
    Ok(())
}

#[derive(Default)]
struct Cursor {
    segment: u64,
    offset: u64,
    inode: Option<u64>,
    frame_sequence: u64,
    sequence: u64,
    state: Option<State>,
    projection: Projection,
}

impl Cursor {
    fn read_segment(&mut self, file: &mut File, limit: u64) -> Result<()> {
        require(limit >= self.offset, "OKX Paper journal was truncated")?;
        while self.offset < limit {
            file.seek(SeekFrom::Start(self.offset))?;
            let mut bytes = Vec::new();
            file.take(limit.saturating_sub(self.offset).min(MAX_READ))
                .read_to_end(&mut bytes)?;
            let mut tail = bytes.as_slice();
            while !tail.is_empty() {
                let frame = match decode_at(tail, 0) {
                    Ok(frame) => frame,
                    Err(DecodeError::Short) => break,
                    Err(_) => return Err(Error::Invalid("OKX Paper journal frame checksum")),
                };
                require(
                    frame.header.seq == super::add(self.frame_sequence, 1)?,
                    "OKX Paper journal frame sequence",
                )?;
                self.frame_sequence = frame.header.seq;
                match frame.header.kind {
                    SEGMENT_START => (),
                    OPEN if self.state.is_none() => {
                        self.state = Some(State::new(decode(frame.payload)?)?);
                    }
                    BATCH => {
                        let record: Record = decode(frame.payload)?;
                        let state = self
                            .state
                            .as_mut()
                            .ok_or(Error::Invalid("OKX Paper journal opening"))?;
                        replay_batch(
                            state,
                            self.sequence,
                            &record,
                            None,
                            |event, result, state| self.projection.observe(event, result, state),
                        )?;
                        self.sequence = record.sequence;
                    }
                    _ => return Err(Error::Invalid("OKX Paper journal entry kind")),
                }
                tail = tail
                    .get(frame.total_len()..)
                    .ok_or(Error::Invalid("OKX Paper frame size"))?;
            }
            let consumed = u64::try_from(bytes.len().saturating_sub(tail.len()))
                .map_err(|_| Error::Invalid("OKX Paper read size"))?;
            if consumed == 0 {
                break;
            }
            self.offset = super::add(self.offset, consumed)?;
        }
        Ok(())
    }
}

fn segment_name(segment: u64) -> String {
    format!("seg-{segment:020}.pmj")
}

pub(crate) fn run(source: &Path, args: &[&str]) -> Result<String> {
    let (output, once) = match args {
        [output] => (Path::new(output), false),
        [output, "--once"] => (Path::new(output), true),
        _ => {
            return Err(Error::Invalid(
                "paper-calibrated-project-okx JOURNAL OUTPUT [--once]",
            ))
        }
    };
    require(
        !fs::canonicalize(output)?.starts_with(fs::canonicalize(source)?),
        "OKX Paper replay output must be outside the journal",
    )?;
    let mut cursor = Cursor {
        segment: 1,
        ..Cursor::default()
    };
    // Wait a poll before consuming a new active byte range. This keeps the
    // reader off the writer's sync path. A partial final frame stays pending.
    let mut observed = None;
    let mut published = None;
    loop {
        let mut file = File::open(source.join(segment_name(cursor.segment)))?;
        let metadata = file.metadata()?;
        require(
            cursor.inode.is_none_or(|inode| inode == metadata.ino())
                && cursor.offset <= metadata.len(),
            "OKX Paper journal file replaced or truncated",
        )?;
        cursor.inode = Some(metadata.ino());
        let next = super::add(cursor.segment, 1)?;
        let rotated = source.join(segment_name(next)).try_exists()?;
        let limit = if once || rotated {
            metadata.len()
        } else {
            observed.unwrap_or(0)
        };
        cursor.read_segment(&mut file, limit.min(metadata.len()))?;
        if rotated {
            require(
                cursor.offset == metadata.len(),
                "OKX Paper sealed segment tail",
            )?;
            cursor.segment = next;
            cursor.offset = 0;
            cursor.inode = None;
            observed = None;
            continue;
        }
        if cursor.state.is_some() && published != Some(cursor.sequence) {
            cursor.projection.publish(output, cursor.sequence)?;
            published = Some(cursor.sequence);
        }
        if once {
            require(cursor.state.is_some(), "OKX Paper journal opening")?;
            return Ok(json!({"sequence": cursor.sequence}).to_string());
        }
        observed = Some(metadata.len());
        std::thread::sleep(REFRESH);
    }
}
