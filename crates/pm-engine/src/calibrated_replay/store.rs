//! One durable, simulated account per Paper profile. Replay consumes the market
//! facts and samples committed with each batch, without a feed or a cohort file.
use super::{candidate, fill_key, Input, MakerCohort, Pending, Point, Role, Sample};
use crate::{account::ExecutionAccount, require, Error, Result};
use pm_journal::{LiveBound, SegmentedWriter, StopFence};
use pm_types::{InstrumentId, IntentId, Micros, Side};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufWriter, Read, Write},
    path::Path,
};

const MARKER: &[u8] = b"calibrated_paper_v1=";
const OPEN: u16 = 515;
const BATCH: u16 = 13;
const SEGMENT_START: u16 = 1024;
const MAX_BATCH: usize = 256;
const MAX_MARKETS: usize = 720;
const MAX_ORDERS: usize = 65_536;
const MAX_INPUT: u64 = 512 * 1024;
const UTC_DAY_MS: u64 = 86_400_000;
type TranscriptSink<'a> = &'a mut dyn FnMut(&str) -> Result<()>;

mod execution_evidence;
mod external_market;
#[cfg(all(unix, feature = "strategy"))]
mod external_service;
#[cfg(unix)]
pub(crate) mod okx_replay;
mod rebate;
#[cfg(all(unix, feature = "strategy"))]
mod service;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Profile {
    #[serde(rename = "dual_mm")]
    DualMm,
    Wvm,
    AskForApproval,
    DspHydrogen,
    BosonaG2,
}

impl Profile {
    fn name(self) -> &'static str {
        match self {
            Self::DualMm => "dual_mm",
            Self::Wvm => "wvm",
            Self::AskForApproval => "ask-for-approval",
            Self::DspHydrogen => "dsp-hydrogen",
            Self::BosonaG2 => "bosona-g2",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
enum Series {
    Btc5,
    Eth5,
}

impl Series {
    fn prefix(self) -> &'static str {
        match self {
            Self::Btc5 => "btc",
            Self::Eth5 => "eth",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Market {
    series: Series,
    start_s: u64,
    slug: String,
    condition_id: String,
    up_token: String,
    down_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external: Option<external_market::ExternalMarket>,
}

fn token(text: &str) -> Result<InstrumentId> {
    require(!text.starts_with('0'), "paper noncanonical token")?;
    Ok(InstrumentId::from_decimal_str(text)?)
}

impl Market {
    fn validate(&self, profile: Profile) -> Result<()> {
        if let Some(external) = &self.external {
            require(
                matches!(profile, Profile::DualMm | Profile::Wvm),
                "external Paper profile",
            )?;
            return external.validate(self);
        }
        let condition = self.condition_id.strip_prefix("0x");
        require(
            condition.is_some_and(|hex| {
                hex.len() == 64
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    && hex.bytes().any(|b| b != b'0')
            }),
            "paper condition ID",
        )?;
        require(
            self.start_s > 0
                && self.start_s.is_multiple_of(300)
                && self.slug == format!("{}-updown-5m-{}", self.series.prefix(), self.start_s),
            "paper window identity",
        )?;
        require(
            self.series == Series::Btc5 || matches!(profile, Profile::DualMm | Profile::Wvm),
            "paper profile market scope",
        )?;
        require(
            token(&self.up_token)? != token(&self.down_token)?,
            "paper outcome token collision",
        )?;
        self.end_ms()?;
        Ok(())
    }

    fn start_ms(&self) -> Result<u64> {
        self.start_s
            .checked_mul(1_000)
            .ok_or(Error::Invalid("paper window time"))
    }

    fn end_ms(&self) -> Result<u64> {
        add(self.start_ms()?, 300_000)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Holding {
    shares_micros: i64,
    cost_micros: i64,
}

impl Holding {
    fn valid(self) -> bool {
        self.shares_micros >= 0
            && self.cost_micros >= 0
            && (self.shares_micros > 0 || self.cost_micros == 0)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OpeningWindow {
    market: Market,
    up: Holding,
    down: Holding,
    realized_micros: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    took_up: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    took_down: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DailyRealized {
    day: u64,
    pnl_micros: i64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Opening {
    version: u8,
    profile: Profile,
    cash_micros: i64,
    #[serde(default)]
    realized_micros: i64,
    #[serde(default)]
    last_order_id: u64,
    #[serde(default)]
    positions: Vec<OpeningWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rebates: Option<rebate::Rebates>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daily_realized: Option<DailyRealized>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calibration_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wvm_strategy: Option<crate::wvm_strategy::Strategy>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Payout {
    winner: Outcome,
    resolved_at_ms: u64,
    evidence_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    yes_fraction_micros: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
enum Outcome {
    Up,
    Down,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Market {
        at_ms: u64,
        market: Market,
    },
    Admit {
        at_ms: u64,
        condition_id: String,
    },
    Execution {
        point: Point,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        book_prices: Option<[u32; 4]>,
    },
    MarketEvidence {
        at_ms: u64,
        input: execution_evidence::EvidenceInput,
    },
    EvidenceOrder {
        at_ms: u64,
        order: execution_evidence::OrderInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        book_prices: Option<[u32; 4]>,
    },
    Settlement {
        at_ms: u64,
        condition_id: String,
        payout: Payout,
    },
    Retire {
        at_ms: u64,
    },
}

impl Event {
    fn time(&self) -> u64 {
        match self {
            Self::Market { at_ms, .. }
            | Self::Admit { at_ms, .. }
            | Self::MarketEvidence { at_ms, .. }
            | Self::EvidenceOrder { at_ms, .. }
            | Self::Retire { at_ms }
            | Self::Settlement { at_ms, .. } => *at_ms,
            Self::Execution { point, .. } => point.at_ms,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    sequence: u64,
    events: Vec<Event>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    sequence: u64,
    request_sha256: [u8; 32],
    events: Vec<Event>,
    result_sha256: [u8; 32],
    after: [u8; 32],
}

#[derive(Clone, Serialize)]
struct Window {
    market: Market,
    up: Holding,
    down: Holding,
    realized_micros: i64,
    payout: Option<Payout>,
    settlement_micros: Option<i64>,
    admitted: bool,
    last_up_ms: Option<u64>,
    last_down_ms: Option<u64>,
    last_book_prices: Option<[u32; 4]>,
    fills: u64,
    halted: bool,
    took_up: bool,
    took_down: bool,
    settled_at_ms: Option<u64>,
}

impl Window {
    fn holding(&mut self, side: Outcome) -> &mut Holding {
        match side {
            Outcome::Up => &mut self.up,
            Outcome::Down => &mut self.down,
        }
    }
}

#[derive(Clone)]
struct State {
    profile: Profile,
    account: ExecutionAccount<Pending>,
    windows: BTreeMap<String, Window>,
    instruments: BTreeMap<InstrumentId, (String, Outcome)>,
    now_ms: u64,
    last_order_id: u64,
    realized_micros: i64,
    pending_prices: BTreeMap<u64, [u32; 4]>,
    rebates: Option<rebate::Rebates>,
    daily_realized: Option<DailyRealized>,
    calibration_sequence: Option<u64>,
    evidence: execution_evidence::Matching,
    wvm_strategy: Option<crate::wvm_strategy::Strategy>,
    strategy_sha256: Option<String>,
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("paper counter overflow"))
}

fn money(value: Option<i64>) -> Result<i64> {
    value.ok_or(Error::Invalid("paper money overflow"))
}

impl State {
    fn new(open: Opening) -> Result<Self> {
        if let Some(rebates) = &open.rebates {
            rebates.check()?;
        }
        require(
            open.version == 1 && open.positions.len() <= MAX_MARKETS,
            "paper opening schema",
        )?;
        let strategy_sha256 = open
            .wvm_strategy
            .as_ref()
            .map(crate::wvm_strategy::Strategy::hash)
            .transpose()?;
        if strategy_sha256.is_some() {
            require(
                matches!(open.profile, Profile::Wvm)
                    && open.positions.iter().all(|row| {
                        row.market.series == Series::Btc5 && row.market.external.is_none()
                    }),
                "WVM strategy requires a Polymarket BTC5 paper journal",
            )?;
        }
        let inventories: Vec<_> = open
            .positions
            .iter()
            .map(|row| {
                row.market.validate(open.profile)?;
                require(row.up.valid() && row.down.valid(), "paper opening holdings")?;
                Ok([
                    (
                        token(&row.market.up_token)?,
                        Micros::new(row.up.shares_micros),
                    ),
                    (
                        token(&row.market.down_token)?,
                        Micros::new(row.down.shares_micros),
                    ),
                ])
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        let account = ExecutionAccount::new(
            Micros::new(open.cash_micros),
            &inventories,
            MAX_MARKETS.saturating_mul(2),
            MAX_ORDERS,
            Some(MAX_ORDERS),
        )?;
        let mut state = Self {
            profile: open.profile,
            account,
            windows: BTreeMap::new(),
            instruments: BTreeMap::new(),
            now_ms: 0,
            last_order_id: open.last_order_id,
            realized_micros: open.realized_micros,
            pending_prices: BTreeMap::new(),
            rebates: open.rebates,
            daily_realized: open.daily_realized,
            calibration_sequence: open.calibration_sequence,
            evidence: execution_evidence::Matching::default(),
            wvm_strategy: open.wvm_strategy,
            strategy_sha256,
        };
        for row in open.positions {
            state.index(row)?;
        }
        Ok(state)
    }

    fn index(&mut self, row: OpeningWindow) -> Result<()> {
        let condition = row.market.condition_id.clone();
        require(
            !self.windows.contains_key(&condition) && self.windows.len() < MAX_MARKETS,
            "paper duplicate condition or window capacity",
        )?;
        require(
            !self.windows.values().any(|v| {
                v.market.series == row.market.series && v.market.start_s == row.market.start_s
            }),
            "paper window mapped to multiple conditions",
        )?;
        self.instruments.insert(
            token(&row.market.up_token)?,
            (condition.clone(), Outcome::Up),
        );
        self.instruments.insert(
            token(&row.market.down_token)?,
            (condition.clone(), Outcome::Down),
        );
        self.windows.insert(
            condition,
            Window {
                market: row.market,
                up: row.up,
                down: row.down,
                realized_micros: row.realized_micros,
                payout: None,
                settlement_micros: None,
                admitted: false,
                last_up_ms: None,
                last_down_ms: None,
                last_book_prices: None,
                fills: 0,
                halted: false,
                took_up: row.took_up,
                took_down: row.took_down,
                settled_at_ms: None,
            },
        );
        Ok(())
    }

    fn market(&mut self, market: Market) -> Result<Value> {
        require(
            self.wvm_strategy.is_none()
                || (market.series == Series::Btc5 && market.external.is_none()),
            "frozen WVM strategy only covers Polymarket BTC5",
        )?;
        market.validate(self.profile)?;
        if let Some(window) = self.windows.get(&market.condition_id) {
            require(window.market == market, "paper market identity conflict")?;
            return Ok(json!({"status":"known_market"}));
        }
        require(self.now_ms < market.end_ms()?, "paper market already ended")?;
        self.account.register(token(&market.up_token)?)?;
        self.account.register(token(&market.down_token)?)?;
        self.index(OpeningWindow {
            market,
            up: Holding::default(),
            down: Holding::default(),
            realized_micros: 0,
            took_up: false,
            took_down: false,
        })?;
        Ok(json!({"status":"market_registered"}))
    }

    fn fill(
        &mut self,
        id: IntentId,
        instrument: InstrumentId,
        price_pips: u32,
        key: pm_ledger::ExecutionKey,
        record_rebates: bool,
    ) -> Result<Option<i64>> {
        let row = self
            .account
            .book()
            .trade(&key)
            .ok_or(Error::Invalid("paper fill not booked"))?;
        let execution = row.trade().execution();
        require(
            row.instrument() == instrument,
            "paper fill instrument mismatch",
        )?;
        let (condition, outcome) = self
            .instruments
            .get(&instrument)
            .ok_or(Error::Invalid("paper fill market"))?;
        let window = self
            .windows
            .get_mut(condition)
            .ok_or(Error::Invalid("paper fill window"))?;
        let holding = window.holding(*outcome);
        let cash = execution.cash_delta().micros();
        let shares = execution.share_delta().micros();
        let realized = if execution.side() == Side::Buy {
            holding.cost_micros = money(holding.cost_micros.checked_sub(cash))?;
            0
        } else {
            let basis = i128::from(holding.cost_micros)
                .checked_mul(i128::from(shares).saturating_neg())
                .and_then(|cost| cost.checked_div(holding.shares_micros.into()))
                .and_then(|cost| i64::try_from(cost).ok())
                .ok_or(Error::Invalid("paper sale cost basis"))?;
            holding.cost_micros = money(holding.cost_micros.checked_sub(basis))?;
            money(cash.checked_sub(basis))?
        };
        holding.shares_micros = money(holding.shares_micros.checked_add(shares))?;
        require(
            holding.valid()
                && self
                    .account
                    .book()
                    .ledger(instrument)?
                    .settled_shares()
                    .micros()
                    == holding.shares_micros,
            "paper holdings diverged from ledger",
        )?;
        window.realized_micros = money(window.realized_micros.checked_add(realized))?;
        window.halted |= execution.side() == Side::Sell;
        window.fills = add(window.fills, 1)?;
        window.last_book_prices = self.pending_prices.get(&id.get()).copied();
        let order = self
            .account
            .orders()
            .get(&id.get())
            .ok_or(Error::Invalid("paper fill owner"))?;
        let taker = order.simulator.uses_depth();
        match outcome {
            Outcome::Up => {
                window.last_up_ms = Some(self.now_ms);
                window.took_up |= taker;
            }
            Outcome::Down => {
                window.last_down_ms = Some(self.now_ms);
                window.took_down |= taker;
            }
        }
        self.realized_micros = money(self.realized_micros.checked_add(realized))?;
        self.rebates
            .as_mut()
            .filter(|_| record_rebates)
            .map(|rebates| {
                let quantity = money(shares.checked_abs())?;
                rebates.fill(
                    !taker,
                    quantity,
                    price_pips,
                    order.nominal_fee_rate_ppm,
                    execution.cash_fee().micros(),
                )
            })
            .transpose()
    }

    fn execution(&mut self, point: Point, prices: Option<[u32; 4]>) -> Result<Value> {
        require(
            !self.evidence.enabled(),
            "legacy fill events cannot drive evidence matching",
        )?;
        let id = IntentId::new(point.id)?;
        let key = fill_key(id)?;
        let instrument = match &point.input {
            Input::Order {
                token: asset,
                end_ms,
                immediate_taker,
                ..
            } => {
                require(
                    !*immediate_taker || matches!(self.profile, Profile::Wvm),
                    "paper immediate profile",
                )?;
                require(
                    point.id > self.last_order_id,
                    "paper order ID must increase",
                )?;
                self.last_order_id = point.id;
                if !immediate_taker {
                    self.calibration_sequence = self
                        .calibration_sequence
                        .map(|value| add(value, 1))
                        .transpose()?;
                }
                let instrument = token(asset)?;
                let (market, _) = self
                    .instruments
                    .get(&instrument)
                    .ok_or(Error::Invalid("paper order market"))?;
                let window = &self
                    .windows
                    .get(market)
                    .ok_or(Error::Invalid("paper order window"))?
                    .market;
                require(
                    *end_ms == window.end_ms()? && point.at_ms >= window.start_ms()?,
                    "paper order window mismatch",
                )?;
                instrument
            }
            Input::Poll { .. } => self
                .account
                .orders()
                .get(&id.get())
                .ok_or(Error::Invalid("paper order owner"))?
                .core()
                .risk()
                .intent()
                .instrument(),
        };
        let previous = self.account.book().trade(&key).is_some();
        let submitting = matches!(point.input, Input::Order { .. });
        require(
            prices.is_none() || submitting,
            "paper quote context belongs to submission",
        )?;
        let mut result = candidate(&mut self.account, point, None)?;
        if let Some(prices) = prices {
            if self
                .account
                .orders()
                .get(&id.get())
                .is_some_and(|order| !order.terminal())
            {
                self.pending_prices.insert(id.get(), prices);
            }
        }
        if !previous && self.account.book().trade(&key).is_some() {
            let pips = result
                .get("price_pips")
                .and_then(Value::as_u64)
                .and_then(|price| u32::try_from(price).ok())
                .ok_or(Error::Invalid("paper fill price"))?;
            if let Some(earned) = self.fill(id, instrument, pips, key, true)? {
                result
                    .as_object_mut()
                    .ok_or(Error::Invalid("paper fill projection"))?
                    .insert("rebate_micros".into(), json!(earned));
            }
        }
        if self
            .account
            .orders()
            .get(&id.get())
            .is_some_and(crate::account::Record::terminal)
        {
            self.pending_prices.remove(&id.get());
        }
        Ok(result)
    }

    fn settle(&mut self, condition: &str, payout: Payout) -> Result<Value> {
        let window = self
            .windows
            .get_mut(condition)
            .ok_or(Error::Invalid("paper payout market missing"))?;
        if let Some(old) = &window.payout {
            require(old == &payout, "paper payout conflict")?;
            return Ok(json!({"status":"already_settled"}));
        }
        require(
            payout.resolved_at_ms >= window.market.end_ms()?
                && payout.resolved_at_ms <= self.now_ms
                && payout.evidence_sha256.len() == 64
                && payout
                    .evidence_sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
                && payout.evidence_sha256.bytes().any(|b| b != b'0'),
            "paper payout evidence",
        )?;
        let up = token(&window.market.up_token)?;
        let down = token(&window.market.down_token)?;
        require(
            !self.account.orders().values().any(|order| {
                !order.terminal() && [up, down].contains(&order.core().risk().intent().instrument())
            }),
            "paper payout has pending orders",
        )?;
        let (yes, no) = match (&window.market.external, payout.yes_fraction_micros) {
            (Some(market), Some(yes)) => (
                market.net_payout(yes)?,
                market.net_payout(1_000_000i64.saturating_sub(yes))?,
            ),
            (None, None) if payout.winner == Outcome::Up => (1_000_000, 0),
            (None, None) => (0, 1_000_000),
            _ => return Err(Error::Invalid("paper payout venue identity")),
        };
        let upper = self.account.redeem(up, Micros::new(yes))?;
        let lower = self.account.redeem(down, Micros::new(no))?;
        let cash = money(upper.cash_micros.checked_add(lower.cash_micros))?;
        let net = money(
            cash.checked_sub(window.up.cost_micros)
                .and_then(|n| n.checked_sub(window.down.cost_micros)),
        )?;
        self.realized_micros = money(self.realized_micros.checked_add(net))?;
        window.settlement_micros = Some(money(net.checked_add(window.realized_micros))?);
        window.payout = Some(payout);
        window.settled_at_ms = Some(self.now_ms);
        self.evidence.settle(condition, up, down);
        Ok(
            json!({"status":"settled","payout_micros":cash,"net_pnl_micros":window.settlement_micros}),
        )
    }

    fn retire(&mut self) -> Result<Value> {
        let retired = self
            .account
            .orders()
            .iter()
            .take_while(|(_, row)| row.terminal())
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        if let Some(&through) = retired.last() {
            self.account.retire(through, &retired)?;
        }
        // Daily strategy limits still use all results observed during this UTC day.
        // Earlier payouts and the original order receipts remain in the PMJ stream.
        let day_start = self
            .now_ms
            .saturating_sub(self.now_ms.checked_rem(UTC_DAY_MS).unwrap_or_default());
        let paid = self
            .windows
            .iter()
            .filter(|(_, row)| row.settled_at_ms.is_some_and(|settled| settled < day_start))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let mut removed = 0u64;
        for id in paid {
            let row = self
                .windows
                .get(&id)
                .ok_or(Error::Invalid("paper retained window"))?;
            let assets = [token(&row.market.up_token)?, token(&row.market.down_token)?];
            if self
                .account
                .orders()
                .values()
                .any(|o| assets.contains(&o.core().risk().intent().instrument()))
            {
                continue;
            }
            self.account.retire_redeemed(&assets)?;
            self.windows.remove(&id);
            for asset in assets {
                self.instruments.remove(&asset);
            }
            removed = add(removed, 1)?;
        }
        Ok(json!({"status":"retired","orders":retired.len(),"windows":removed}))
    }

    fn apply(&mut self, event: Event) -> Result<Value> {
        let at = event.time();
        require(
            at > 0 && at >= self.now_ms,
            "paper event time moved backward",
        )?;
        self.now_ms = at;
        let credits = self
            .rebates
            .as_mut()
            .map(|r| r.roll(at))
            .transpose()?
            .unwrap_or_default();
        for credit in &credits {
            self.account
                .credit_cash(Micros::new(credit.amount_micros))?;
        }
        let mut result = match event {
            Event::MarketEvidence { input, .. } => self.apply_evidence(input),
            Event::EvidenceOrder {
                order, book_prices, ..
            } => self.reserve_evidence(order, book_prices),
            Event::Market { market, .. } => self.market(market),
            Event::Admit { condition_id, .. } => {
                let row = self
                    .windows
                    .get_mut(&condition_id)
                    .ok_or(Error::Invalid("paper admission market"))?;
                let elapsed = at.saturating_sub(row.market.start_ms()?);
                require(
                    at >= row.market.start_ms()?
                        && matches!(self.profile, Profile::BosonaG2)
                        && (5_000..=13_000).contains(&elapsed),
                    "paper early window admission",
                )?;
                row.admitted = true;
                Ok(json!({"status":"window_admitted"}))
            }
            Event::Execution { point, book_prices } => self.execution(point, book_prices),
            Event::Retire { .. } => self.retire(),
            Event::Settlement {
                condition_id,
                payout,
                ..
            } => self.settle(&condition_id, payout),
        }?;
        if !credits.is_empty() {
            result
                .as_object_mut()
                .ok_or(Error::Invalid("paper credit projection"))?
                .insert("rebate_credits".into(), json!(credits));
        }
        Ok(result)
    }

    fn view(&self) -> Result<Value> {
        let pending: Vec<_> = self.account.orders().iter().filter(|(_, row)| !row.terminal()).map(|(id, row)| {
            json!({"id": id, "due_ms": row.simulator.due_ms(), "eligible": row.simulator.eligible(),
                "matched_micros": row.matched()})
        }).collect();
        let mut result = json!({"profile":self.profile, "clock_ms":self.now_ms, "last_order_id":self.last_order_id,
            "cash_micros":self.account.book().settled_cash().micros(), "free_cash_micros":self.account.free_cash()?,
            "realized_micros":self.realized_micros, "windows":self.windows, "pending":pending, "pending_prices":self.pending_prices});
        if let Some(hash) = &self.strategy_sha256 {
            result
                .as_object_mut()
                .ok_or(Error::Invalid("paper strategy projection"))?
                .insert("wvm_strategy_sha256".into(), json!(hash));
        }
        if let Some(evidence) = self.evidence.view()? {
            result
                .as_object_mut()
                .ok_or(Error::Invalid("paper evidence state projection"))?
                .insert("evidence_matching".into(), evidence);
        }
        if let Some(rebates) = &self.rebates {
            result
                .as_object_mut()
                .ok_or(Error::Invalid("paper rebate state projection"))?
                .insert("rebates".into(), json!(rebates));
        }
        if let Some(day) = self.daily_realized {
            result
                .as_object_mut()
                .ok_or(Error::Invalid("paper daily P&L projection"))?
                .insert("daily_realized".into(), json!(day));
        }
        if let Some(sequence) = self.calibration_sequence {
            result
                .as_object_mut()
                .ok_or(Error::Invalid("paper calibration sequence projection"))?
                .insert("calibration_sequence".into(), json!(sequence));
        }
        Ok(result)
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(MAX_INPUT.saturating_add(1))
        .read_to_end(&mut data)?;
    require(
        u64::try_from(data.len()).is_ok_and(|n| n <= MAX_INPUT),
        "paper input bound",
    )?;
    Ok(serde_json::from_slice(&data)?)
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = MARKER.to_vec();
    bytes.extend(serde_json::to_vec(value)?);
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(serde_json::from_slice(
        bytes
            .strip_prefix(MARKER)
            .ok_or(Error::Invalid("foreign calibrated journal"))?,
    )?)
}

fn hash<T: Serialize>(value: &T) -> Result<[u8; 32]> {
    Ok(pm_codec::sha256(&serde_json::to_vec(value)?))
}

struct Owner {
    writer: SegmentedWriter,
    stop: StopFence,
    state: State,
    sequence: u64,
    last_request: Option<[u8; 32]>,
    latest: Vec<Value>,
    projection: Option<BufWriter<fs::File>>,
}

impl Owner {
    fn init(dir: &Path, open: Opening) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        stop.check()?;
        let state = State::new(open.clone())?;
        fs::create_dir_all(dir)?;
        let (mut writer, _) = SegmentedWriter::open(dir, 1, LiveBound::Fresh)?;
        writer.commit(OPEN, 0, 0, &encode(&open)?)?;
        Ok(Self {
            writer,
            stop,
            state,
            sequence: 0,
            last_request: None,
            latest: Vec::new(),
            projection: None,
        })
    }

    fn load(dir: &Path) -> Result<Self> {
        Self::read_with(dir, None)
    }

    fn read_with(dir: &Path, mut emit: Option<TranscriptSink<'_>>) -> Result<Self> {
        let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
        stop.check()?;
        let (writer, report) = SegmentedWriter::open(dir, 1, LiveBound::KnownOnDisk)?;
        require(
            report.placement_hold.is_none(),
            "paper journal recovery review required",
        )?;
        let mut state = None;
        let mut sequence = 0;
        let mut last_request = None;
        let mut latest = Vec::new();
        for index in 0..writer.segment_count() {
            let bytes = writer.read_segment(index)?;
            let mut tail = bytes.as_slice();
            while !tail.is_empty() {
                let frame = pm_codec::decode_at(tail, 0)
                    .map_err(|_| Error::Invalid("paper journal frame"))?;
                tail = tail
                    .get(frame.total_len()..)
                    .ok_or(Error::Invalid("paper journal frame length"))?;
                match frame.header.kind {
                    SEGMENT_START => (),
                    OPEN => {
                        require(state.is_none(), "paper duplicate opening")?;
                        let opening = decode(frame.payload)?;
                        state = Some(State::new(opening)?);
                        if let Some(write) = emit.as_deref_mut() {
                            let body = frame
                                .payload
                                .strip_prefix(MARKER)
                                .ok_or(Error::Invalid("paper opening marker"))?;
                            write(
                                std::str::from_utf8(body)
                                    .map_err(|_| Error::Invalid("paper opening UTF-8"))?,
                            )?;
                        }
                    }
                    BATCH => {
                        let record: Record = decode(frame.payload)?;
                        let state = state
                            .as_mut()
                            .ok_or(Error::Invalid("paper journal missing opening"))?;
                        latest = replay_batch(state, sequence, &record, |_, _, _| Ok(()))?;
                        sequence = record.sequence;
                        last_request = Some(record.request_sha256);
                        if let Some(write) = emit.as_deref_mut() {
                            write(&serde_json::to_string(&json!({
                                "sequence": sequence, "events": record.events, "results": latest
                            }))?)?;
                        }
                    }
                    _ => return Err(Error::Invalid("foreign paper journal entry")),
                }
            }
        }
        Ok(Self {
            writer,
            stop,
            state: state.ok_or(Error::Invalid("paper journal missing opening"))?,
            sequence,
            last_request,
            latest,
            projection: None,
        })
    }

    fn apply(&mut self, mut request: Request, cohort: Option<&MakerCohort>) -> Result<()> {
        self.stop.check()?;
        require(
            (1..=MAX_BATCH).contains(&request.events.len()),
            "paper batch size",
        )?;
        let fingerprint = hash(&request)?;
        if request.sequence == self.sequence {
            return require(
                self.last_request == Some(fingerprint),
                "paper conflicting retry",
            );
        }
        require(
            request.sequence == add(self.sequence, 1)?,
            "paper sequence must follow last commit",
        )?;
        let mut calibration_sequence = self.state.calibration_sequence;
        for event in &mut request.events {
            if let Event::Execution { point, .. } = event {
                if let Input::Order {
                    role,
                    maker_sample,
                    immediate_taker,
                    ..
                } = &mut point.input
                {
                    if !*immediate_taker {
                        calibration_sequence = calibration_sequence
                            .map(|value| add(value, 1))
                            .transpose()?;
                    }
                    if matches!(role, Role::Maker) && maker_sample.is_none() {
                        let calibration =
                            cohort.ok_or(Error::Invalid("paper maker sample missing"))?;
                        *maker_sample = Some(Sample::from(calibration.sample(
                            self.state.profile.name(),
                            calibration_sequence.unwrap_or(point.id),
                        )?));
                    }
                }
            }
        }
        let mut next = self.state.clone();
        let latest = request
            .events
            .iter()
            .cloned()
            .map(|event| next.apply(event))
            .collect::<Result<Vec<_>>>()?;
        let record = Record {
            sequence: request.sequence,
            request_sha256: fingerprint,
            events: request.events,
            result_sha256: hash(&latest)?,
            after: hash(&next.view()?)?,
        };
        self.stop.check()?;
        self.writer.commit(BATCH, 0, 0, &encode(&record)?)?;
        crate::checkpoint("after-calibrated-paper-commit")?;
        self.state = next;
        self.sequence = record.sequence;
        self.last_request = Some(fingerprint);
        self.latest = latest;
        if let Some(out) = &mut self.projection {
            write_transcript(out, self.sequence, &record.events, &self.latest)?;
            out.flush()?;
        }
        Ok(())
    }

    fn view(&self) -> Result<String> {
        Ok(serde_json::to_string(
            &json!({"sequence":self.sequence, "state":self.state.view()?, "results":self.latest}),
        )?)
    }
}

fn replay_batch(
    state: &mut State,
    sequence: u64,
    record: &Record,
    mut observe: impl FnMut(&Event, &Value, &State) -> Result<()>,
) -> Result<Vec<Value>> {
    require(
        record.sequence == add(sequence, 1)? && (1..=MAX_BATCH).contains(&record.events.len()),
        "paper committed sequence or batch size",
    )?;
    let results = record
        .events
        .iter()
        .map(|event| {
            let result = state.apply(event.clone())?;
            observe(event, &result, state)?;
            Ok(result)
        })
        .collect::<Result<Vec<_>>>()?;
    require(
        hash(&results)? == record.result_sha256 && hash(&state.view()?)? == record.after,
        "paper journal result or state mismatch",
    )?;
    Ok(results)
}

fn write_transcript(
    out: &mut impl Write,
    sequence: u64,
    events: &[Event],
    results: &[Value],
) -> Result<()> {
    serde_json::to_writer(
        &mut *out,
        &json!({
            "sequence": sequence, "events": events, "results": results
        }),
    )?;
    writeln!(out)?;
    Ok(())
}

#[cfg(all(unix, feature = "strategy"))]
fn projected_owner(dir: &Path, path: &Path) -> Result<Owner> {
    let journal = fs::canonicalize(dir)?;
    let projection_parent = fs::canonicalize(
        path.parent()
            .ok_or(Error::Invalid("paper projection parent"))?,
    )?;
    require(
        path.is_absolute() && journal.parent() == Some(projection_parent.as_path()),
        "paper projection must be beside its journal",
    )?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::Invalid("paper projection filename"))?;
    let pending_path = path.with_file_name(format!(".{name}.{}.tmp", pm_venue::wall_time_ns()?));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending_path)?;
    let mut out = BufWriter::new(file);
    let result = (|| -> Result<Owner> {
        let mut owner = Owner::read_with(
            dir,
            Some(&mut |line| {
                writeln!(out, "{line}")?;
                Ok(())
            }),
        )?;
        out.flush()?;
        out.get_ref().sync_all()?;
        fs::rename(&pending_path, path)?;
        owner.projection = Some(out);
        Ok(owner)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&pending_path);
    }
    result
}

fn export(dir: &Path, path: &Path) -> Result<String> {
    let journal = fs::canonicalize(dir)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    require(
        !fs::canonicalize(parent)?.starts_with(journal),
        "paper export must be outside its journal",
    )?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let mut out = BufWriter::new(file);
    let result = (|| -> Result<String> {
        let owner = Owner::read_with(
            dir,
            Some(&mut |line| {
                writeln!(out, "{line}")?;
                Ok(())
            }),
        )?;
        let view = owner.view()?;
        writeln!(out, "{view}")?;
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok(serde_json::to_string(&json!({"sequence": owner.sequence}))?)
    })();
    drop(out);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

pub(crate) fn run(command: &str, dir: &Path, args: &[&str]) -> Result<String> {
    match (command, args) {
        ("paper-calibrated-init", [opening]) => Owner::init(dir, read(Path::new(opening))?)?.view(),
        ("paper-calibrated-init", [opening, strategy]) => {
            let mut opening: Opening = read(Path::new(opening))?;
            require(opening.wvm_strategy.is_none(), "paper strategy already specified in opening")?;
            opening.wvm_strategy = Some(read(Path::new(strategy))?);
            Owner::init(dir, opening)?.view()
        }
        ("paper-calibrated-info", []) => Owner::load(dir)?.view(),
        ("paper-calibrated-export", [file]) => export(dir, Path::new(file)),
        #[cfg(all(unix, feature = "strategy"))]
        ("paper-calibrated-check", [settings]) => service::check(dir, read(Path::new(settings))?),
        #[cfg(all(unix, feature = "strategy"))]
        ("paper-calibrated-serve", [settings]) => service::serve(dir, read(Path::new(settings))?),
        #[cfg(all(unix, feature = "strategy"))]
        ("paper-calibrated-mm-replay", [settings, tape]) => {
            service::replay_mm(Owner::load(dir)?, read(Path::new(settings))?, Path::new(tape))
        }
        #[cfg(all(unix, feature = "strategy"))]
        ("paper-calibrated-external-serve", [settings]) =>
            external_service::serve(dir, read(Path::new(settings))?),
        ("paper-calibrated-apply", [batch] | [batch, _]) => {
            let request = read(Path::new(batch))?;
            let cohort = args.get(1).map(|file| MakerCohort::load(Path::new(file))).transpose()?;
            let mut owner = Owner::load(dir)?;
            owner.apply(request, cohort.as_ref())?;
            owner.view()
        }
        _ => Err(Error::Invalid("paper-calibrated-init DIR OPENING.json [STRATEGY.json] | paper-calibrated-info DIR | paper-calibrated-export DIR FILE.jsonl | paper-calibrated-apply DIR BATCH.json [ORDERS.jsonl]")),
    }
}
