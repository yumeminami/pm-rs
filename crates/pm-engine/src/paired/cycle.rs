//! Finite multi-window paper lifecycle; public observations never grant live authority.
use super::{
    add,
    config::Leg,
    minus, plus,
    sources::PairedBinding,
    state::{key, Finality, Input, Reference, State, Venue},
};
use crate::{require, Error, Result};
use pm_feeds::{BookBinding, LifecycleReply, LifecycleRequest, MarketData, Resolution};
use pm_ledger::{Evidence, Settlement};
use pm_oms::sim::{Matcher, Model};
use pm_types::{DepthBook, Micros};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use crate::strategy_runtime::lifecycle::{Policy, METADATA_AGE_MS};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payout {
    pub at_ms: u64,
    pub up_shares: i64,
    pub down_shares: i64,
    pub cash_micros: i64,
    pub cost_micros: i64,
    pub realized_micros: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tracked {
    pub metadata: MarketData,
    pub observed_ms: u64,
    pub enabled: bool,
    pub fault: Option<String>,
    pub resolution: Option<Resolution>,
    pub payout: Option<Payout>,
}
#[derive(Clone, Serialize)]
pub struct Observation {
    pub request: LifecycleRequest,
    pub received_ms: u64,
    pub status: u16,
    pub length: usize,
    pub sha256: String,
    pub fault: Option<String>,
}
#[derive(Clone, Serialize)]
pub struct Cycle {
    pub policy: Policy,
    pub markets: BTreeMap<u64, Tracked>,
    pub last: Option<Observation>,
    pub halted: bool,
}
impl Cycle {
    pub fn ready(&self, id: u64, now: u64) -> bool {
        !self.halted
            && self.markets.get(&id).is_some_and(|m| {
                m.enabled
                    && m.resolution.is_none()
                    && m.observed_ms <= now
                    && now.saturating_sub(m.observed_ms) <= METADATA_AGE_MS
            })
    }
    pub fn settled(&self, id: u64) -> bool {
        self.markets.get(&id).is_some_and(|m| m.payout.is_some())
    }
    pub fn realized(&self) -> Result<i64> {
        self.markets
            .values()
            .filter_map(|m| m.payout.as_ref())
            .try_fold(0, |sum, p| plus(sum, p.realized_micros))
    }
    #[cfg(feature = "paired-stream")]
    pub fn resolutions(&self, now: u64, paid: bool) -> Vec<LifecycleRequest> {
        self.markets
            .values()
            .filter(|m| m.metadata.end_ns / 1_000_000 <= now && m.payout.is_some() == paid)
            .map(|m| LifecycleRequest::Resolve {
                condition: m.metadata.condition,
            })
            .collect()
    }
}
impl State {
    pub fn cycle_books(&self) -> Result<Vec<PairedBinding>> {
        self.cycle_books_at(self.now)
    }
    pub fn cycle_books_at(&self, at: u64) -> Result<Vec<PairedBinding>> {
        let c = self
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("paired missing cycle"))?;
        let mut books = Vec::new();
        for m in &self.config.markets {
            if at / 1000 >= m.quote_end_s || !c.ready(m.id, at) {
                continue;
            }
            let tracked = c
                .markets
                .get(&m.id)
                .ok_or(Error::Invalid("paired cycle identity"))?;
            for leg in [Leg::Up, Leg::Down] {
                books.push(PairedBinding {
                    market: m.id,
                    leg,
                    book: BookBinding {
                        version: 2,
                        provider: c.policy.book_provider,
                        condition: tracked.metadata.condition,
                        instrument: m.token(leg)?.bytes(),
                    },
                });
            }
        }
        require(books.len() <= 8, "paired cycle book capacity")?;
        Ok(books)
    }
    fn admit(
        &mut self,
        c: &mut Cycle,
        data: MarketData,
        received: u64,
        historical: &super::archive::Historical,
    ) -> Result<()> {
        require(
            !historical.collision,
            "paired archived market identity reused",
        )?;
        let m = c.policy.market(&data)?;
        let id = m.id;
        let enabled = data.active && data.accepting && data.order_book && !data.closed;
        if let Some(old) = c.markets.get_mut(&id) {
            let original = self.market(id)?;
            let mut compare = m.clone();
            compare.tick_pips = original.tick_pips; // Live tick updates have their own resnapshot barrier.
            require(
                &compare == original
                    && old.metadata.condition == data.condition
                    && old.metadata.route == data.route
                    && old.metadata.labels == data.labels,
                "paired changed market identity",
            )?;
            old.metadata = data;
            old.observed_ms = received;
            old.enabled = enabled;
            old.fault = None;
        } else {
            require(
                enabled && self.config.markets.len() < 128,
                "paired inactive/full admission",
            )?;
            require(
                c.markets.values().all(|old| {
                    old.metadata.slug != data.slug && old.metadata.condition != data.condition
                }),
                "paired duplicate market",
            )?;
            let mut config = self.config.clone();
            config.markets.push(m.clone());
            config.check()?;
            for leg in [Leg::Up, Leg::Down] {
                self.execution.register(m.token(leg)?)?;
                self.venues.insert(
                    key(id, leg),
                    Venue {
                        depth: DepthBook::default(),
                        matcher: Matcher::new(if self.config.optimistic {
                            Model::Optimistic
                        } else {
                            Model::Conservative
                        }),
                        taken: false,
                        tick_pips: m.tick_pips,
                    },
                );
            }
            self.config = config;
            c.markets.insert(
                id,
                Tracked {
                    metadata: data,
                    observed_ms: received,
                    enabled,
                    fault: None,
                    resolution: None,
                    payout: None,
                },
            );
        }
        Ok(())
    }
    fn observe_cycle(
        &mut self,
        c: &mut Cycle,
        reply: &LifecycleReply,
        received: u64,
        age_ms: u64,
        historical: &super::archive::Historical,
    ) -> Result<()> {
        require(
            received > 0
                && received <= self.now
                && self.now.saturating_sub(received) <= METADATA_AGE_MS
                && age_ms <= METADATA_AGE_MS,
            "paired stale lifecycle observation",
        )?;
        require(
            reply.fault.is_none() && reply.status == 200,
            "paired lifecycle HTTP fault",
        )?;
        match &reply.request {
            LifecycleRequest::Discover { slug } => {
                require(
                    c.policy.discovery(received)?.contains(&reply.request)
                        && c.policy.discovery(self.now)?.contains(&reply.request),
                    "paired discovery window",
                )?;
                let data =
                    pm_feeds::discover_market(reply.body.as_bytes(), &c.policy.gamma_origin, slug)?;
                self.admit(c, data, received, historical)
            }
            LifecycleRequest::Resolve { condition } => {
                if !c
                    .markets
                    .values()
                    .any(|m| m.metadata.condition == *condition)
                {
                    let old = historical
                        .condition
                        .as_ref()
                        .filter(|a| a.tracked.metadata.condition == *condition)
                        .ok_or(Error::Invalid("paired unbound resolution"))?;
                    require(
                        old.tracked.metadata.end_ns / 1_000_000 <= received,
                        "paired early archived resolution read",
                    )?;
                    let resolution = c
                        .policy
                        .resolution(reply.body.as_bytes(), &old.tracked.metadata)?;
                    let accepted = old
                        .tracked
                        .resolution
                        .as_ref()
                        .ok_or(Error::Invalid("paired archived resolution missing"))?;
                    if resolution
                        .as_ref()
                        .is_none_or(|r| r.payouts_micros != accepted.payouts_micros)
                    {
                        c.halted = true;
                        return Err(Error::Invalid("paired conflicting archived resolution"));
                    }
                    let r =
                        resolution.ok_or(Error::Invalid("paired archived resolution missing"))?;
                    require(
                        r.at_ns >= old.tracked.metadata.end_ns
                            && received
                                .checked_mul(1_000_000)
                                .is_some_and(|ns| r.at_ns <= ns),
                        "paired archived resolution causality",
                    )?;
                    return Ok(());
                }
                let m = c
                    .markets
                    .values_mut()
                    .find(|m| m.metadata.condition == *condition)
                    .ok_or(Error::Invalid("paired unbound resolution"))?;
                require(
                    m.metadata.end_ns / 1_000_000 <= received,
                    "paired early resolution read",
                )?;
                let resolution = c.policy.resolution(reply.body.as_bytes(), &m.metadata)?;
                if let Some(old) = &m.resolution {
                    if resolution
                        .as_ref()
                        .is_none_or(|r| r.payouts_micros != old.payouts_micros)
                    {
                        c.halted = true;
                        return Err(Error::Invalid("paired conflicting resolution"));
                    }
                }
                if let Some(r) = resolution {
                    require(
                        r.at_ns >= m.metadata.end_ns
                            && received
                                .checked_mul(1_000_000)
                                .is_some_and(|ns| r.at_ns <= ns),
                        "paired resolution causality",
                    )?;
                    if m.resolution.is_none() {
                        m.resolution = Some(r);
                    }
                }
                m.fault = None;
                Ok(())
            }
        }
    }
    pub fn ingest_cycle(
        &mut self,
        input: &Input,
        historical: &super::archive::Historical,
    ) -> Result<()> {
        if let Input::CycleStart { policy } = input {
            policy.check()?;
            require(
                policy.wvm_btc5.is_none(),
                "WVM requires the authenticated owner",
            )?;
            if let Some(old) = &mut self.cycle {
                if old.policy == *policy {
                    return Ok(());
                }
                // A durable input changes interpretation only for future replies.
                // Do not reset accepted evidence, positions, history or halt state.
                let mut upgraded = old.policy.clone();
                upgraded.version = 2;
                require(
                    old.policy.version == 1 && upgraded == *policy,
                    "paired changed cycle policy",
                )?;
                old.policy = upgraded;
                return Ok(());
            }
            require(
                self.config.markets.is_empty() && self.sources.is_none(),
                "paired cycle requires fresh empty registry",
            )?;
            for symbol in &policy.symbols {
                self.references.insert(*symbol, Reference::default());
            }
            self.cycle = Some(Cycle {
                policy: policy.clone(),
                markets: BTreeMap::new(),
                last: None,
                halted: false,
            });
            return Ok(());
        }
        let Input::CycleReply {
            reply,
            received_ms,
            age_ms,
        } = input
        else {
            return Err(Error::Invalid("paired cycle input"));
        };
        reply.validate()?;
        let mut c = self
            .cycle
            .take()
            .ok_or(Error::Invalid("paired missing cycle"))?;
        // Admission may allocate/register two instruments: plan it atomically too.
        let mut candidate = self.clone();
        let mut candidate_cycle = c.clone();
        let result = candidate.observe_cycle(
            &mut candidate_cycle,
            reply,
            *received_ms,
            *age_ms,
            historical,
        );
        let fault = if result.is_ok() {
            *self = candidate;
            c = candidate_cycle;
            None
        } else {
            c.halted |= candidate_cycle.halted;
            Some(
                if c.halted {
                    "resolution_conflict"
                } else {
                    "observation_rejected"
                }
                .to_owned(),
            )
        };
        if fault.is_some() {
            for m in c.markets.values_mut().filter(|m| match &reply.request {
                LifecycleRequest::Discover { slug } => m.metadata.slug == *slug,
                LifecycleRequest::Resolve { condition } => m.metadata.condition == *condition,
            }) {
                m.fault = fault.clone();
                if matches!(reply.request, LifecycleRequest::Discover { .. }) {
                    m.enabled = false;
                }
            }
        }
        c.last = Some(Observation {
            request: reply.request.clone(),
            received_ms: *received_ms,
            status: reply.status,
            length: reply.body.len(),
            sha256: hex::encode(pm_codec::sha256(reply.body.as_bytes())),
            fault,
        });
        if c.halted {
            self.paused = true;
        }
        self.cycle = Some(c);
        Ok(())
    }
    pub fn cycle_advance(&mut self) -> Result<()> {
        let Some(mut c) = self.cycle.take() else {
            return Ok(());
        };
        if c.halted {
            self.paused = true;
        }
        for m in self.config.markets.clone() {
            if !c.ready(m.id, self.now) || !m.quoting(self.now) {
                // Do not clear fresh future-window books; just end paper quotes.
                let ids: Vec<_> = self
                    .execution
                    .orders()
                    .values()
                    .filter(|o| o.active() && o.spec.market == m.id)
                    .map(|o| o.spec.id)
                    .collect();
                for id in ids {
                    self.finish(id, "market_lifecycle")?;
                }
            }
            let tracked = c
                .markets
                .get_mut(&m.id)
                .ok_or(Error::Invalid("paired cycle registry"))?;
            let Some(resolution) = &tracked.resolution else {
                continue;
            };
            if tracked.payout.is_some() || c.halted {
                continue;
            }
            let last = self
                .rows
                .iter()
                .filter(|r| r.market == m.id)
                .map(|r| r.at_ms)
                .max()
                .unwrap_or(0)
                .max(tracked.metadata.end_ns / 1_000_000);
            if self.now < add(last, c.policy.settlement_delay_ms)? {
                continue;
            }
            let mut cost = 0;
            for row in self.rows.iter_mut().filter(|r| r.market == m.id) {
                if row.status == Finality::Reversed {
                    continue;
                }
                self.execution.observe(crate::account::ExecutionFact {
                    instrument: m.token(row.leg)?,
                    key: row.key()?,
                    execution: row.execution()?,
                    state: Settlement::Final,
                    evidence: Evidence::Direct,
                })?;
                row.status = Finality::Final;
                cost = plus(cost, plus(row.cash, row.fee)?)?;
            }
            let up_index = usize::from(tracked.metadata.selected);
            let down_index = if up_index == 0 { 1 } else { 0 };
            let up = self.execution.redeem(
                m.token(Leg::Up)?,
                Micros::new(
                    *resolution
                        .payouts_micros
                        .get(up_index)
                        .ok_or(Error::Invalid("paired payout index"))?,
                ),
            )?;
            let down = self.execution.redeem(
                m.token(Leg::Down)?,
                Micros::new(
                    *resolution
                        .payouts_micros
                        .get(down_index)
                        .ok_or(Error::Invalid("paired payout index"))?,
                ),
            )?;
            let cash = plus(up.cash_micros, down.cash_micros)?;
            tracked.payout = Some(Payout {
                at_ms: self.now,
                up_shares: up.shares_micros,
                down_shares: down.shares_micros,
                cash_micros: cash,
                cost_micros: cost,
                realized_micros: minus(cash, cost)?,
            });
        }
        self.cycle = Some(c);
        Ok(())
    }
}
