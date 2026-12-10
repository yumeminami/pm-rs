//! Discovery admits instruments into the existing account, never synthetic money.
//! Only a transaction preview mutates here. Identity conflicts latch a quote hold;
//! current metadata, qualified time and the venue's actual-write gate are required.
use super::signals::{Book, State};
use crate::{
    model::Account,
    require,
    strategy_runtime::{
        config::{Leg, Symbol},
        lifecycle::{Policy, METADATA_AGE_MS},
        source_binding::PairedBinding,
    },
    Error, Result,
};
use pm_feeds::{BookBinding, LifecycleReply, LifecycleRequest, MarketBinding, MarketData};
use pm_types::{InstrumentId, MarketMeta, OrderType};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Start {
        policy: Policy,
    },
    Reply {
        reply: LifecycleReply,
        received_ms: u64,
        age_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution_evidence: Option<Box<pm_venue::ReceiptEvidence>>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Tracked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<pm_feeds::Resolution>,
    pub metadata: MarketData,
    pub observed_ms: u64,
    pub session_ready: bool,
    pub closed_seen: bool,
    pub fault: Option<String>,
}
#[derive(Clone, Serialize)]
#[cfg_attr(feature = "auto-strategy", derive(serde::Deserialize))]
pub struct Cycle {
    pub policy: Policy,
    pub markets: BTreeMap<u64, Tracked>,
    pub halted: bool,
    pub last_fault: Option<String>,
}
impl Cycle {
    pub fn requests(&self, now: u64, resolution_cursor: usize) -> Result<Vec<LifecycleRequest>> {
        let mut requests = self.policy.discovery(now)?;
        // At most four active/next discovery requests and one rotating old
        // resolution. A growing unresolved backlog cannot stretch the nominal
        // discovery cadence past the 30-second metadata freshness boundary.
        let unresolved = || {
            self.markets
                .values()
                .filter(|m| m.resolution.is_none() && m.metadata.end_ns / 1_000_000 <= now)
        };
        if let Some(index) = resolution_cursor.checked_rem(unresolved().count()) {
            if let Some(market) = unresolved().nth(index) {
                requests.push(LifecycleRequest::Resolve {
                    condition: market.metadata.condition,
                });
            }
        }
        Ok(requests)
    }
    pub fn ready(&self, id: u64, now: u64) -> bool {
        !self.halted
            && self.markets.get(&id).is_some_and(|m| {
                m.session_ready
                    && !m.closed_seen
                    && m.fault.is_none()
                    && m.observed_ms <= now
                    && now.saturating_sub(m.observed_ms) <= METADATA_AGE_MS
                    && m.metadata.active
                    && m.metadata.accepting
                    && m.metadata.order_book
            })
    }
    pub fn restart(&mut self) {
        for m in self.markets.values_mut() {
            m.session_ready = false;
        }
    }
    fn meta(&self, id: u64, token: InstrumentId, now: u64) -> Result<MarketMeta> {
        require(self.ready(id, now), "automation cycle metadata held")?;
        let mut data = self
            .markets
            .get(&id)
            .ok_or(Error::Invalid("automation cycle market"))?
            .metadata
            .clone();
        let index = data
            .instruments
            .iter()
            .position(|t| *t == token.bytes())
            .ok_or(Error::Invalid("automation cycle token"))?;
        data.selected =
            u8::try_from(index).map_err(|_| Error::Invalid("automation cycle outcome"))?;
        let binding = MarketBinding::new(
            &self.policy.gamma_origin,
            &data.id,
            data.labels
                .get(index)
                .ok_or(Error::Invalid("automation cycle outcome"))?,
            token.bytes(),
        )?;
        Ok(data.core(&binding)?)
    }
}
impl State {
    pub fn cycle_books(&self) -> Result<Vec<PairedBinding>> {
        let cycle = self
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("automation cycle not started"))?;
        let mut books = Vec::new();
        for m in &self.config.markets {
            if self.now / 1000 >= m.quote_end_s || !cycle.ready(m.id, self.now) {
                continue;
            }
            let data = &cycle
                .markets
                .get(&m.id)
                .ok_or(Error::Invalid("automation cycle market"))?
                .metadata;
            for leg in [Leg::Up, Leg::Down] {
                books.push(PairedBinding {
                    market: m.id,
                    leg,
                    book: BookBinding {
                        version: 2,
                        provider: cycle.policy.book_provider,
                        condition: data.condition,
                        instrument: m.token(leg)?.bytes(),
                    },
                });
            }
        }
        require(books.len() <= 16, "automation cycle reader bound")?;
        Ok(books)
    }
}
impl Account {
    pub(crate) fn btc5_trade_condition(&self, token: InstrumentId) -> Option<[u8; 32]> {
        let state = self.automation.as_ref()?;
        let cycle = state.cycle.as_ref().filter(|_| state.native_btc5_cycle())?;
        cycle.markets.values().find_map(|market| {
            market
                .metadata
                .instruments
                .contains(&token.bytes())
                .then_some(market.metadata.condition)
        })
    }

    pub(super) fn ingest_cycle(&mut self, input: &Input) -> Result<()> {
        if let Input::Start { policy } = input {
            policy.check()?;
            let state = self.automation_state()?;
            let shadow = state
                .config
                .parameter_ref
                .strip_prefix("wvm-shadow:")
                .is_some_and(pm_ctl::valid_sha256)
                && self
                    .opening
                    .clob
                    .as_ref()
                    .and_then(|binding| binding.origin.strip_prefix("http://"))
                    .is_some_and(|address| crate::network::address(address).is_ok());
            require(
                state.config.wvm_btc5() == policy.wvm_btc5.is_some()
                    && policy.wvm_btc5.as_ref().is_none_or(|pilot| {
                        policy.symbols.as_slice() == [Symbol::Btc]
                            && if shadow {
                                state.config.params.total_cost_micros == pilot.total_cost_micros
                            } else {
                                state.config.params == pilot.params()
                                    && state.config.parameter_ref
                                        == crate::strategy_runtime::lifecycle::WvmBtc5::PARAMETER_REF
                            }
                    }),
                "WVM requires the frozen BTC5 pilot or isolated shadow policy",
            )?;
            require(
                state.paused && self.runtime.as_ref().is_none_or(|r| r.paused),
                "automation cycle starts paused",
            )?;
            require(
                state.config.markets.iter().all(|m| {
                    policy.symbols.contains(&m.symbol) && policy.allows_market_start(m.start_s)
                }) && self
                    .instrument_ids()
                    .all(|id| self.instrument(id).is_ok_and(|a| a.market.is_none())),
                "automation cycle source ownership",
            )?;
            if let Some(old) = &state.cycle {
                return require(old.policy == *policy, "automation cycle policy immutable");
            }
            require(
                state.sources.is_none(),
                "automation cycle requires fresh source enrollment",
            )?;
            self.automation_mut()?.cycle = Some(Cycle {
                policy: policy.clone(),
                markets: BTreeMap::new(),
                halted: false,
                last_fault: None,
            });
            return Ok(());
        }
        let Input::Reply {
            reply,
            received_ms,
            age_ms,
            resolution_evidence,
        } = input
        else {
            return Err(Error::Invalid("automation cycle input"));
        };
        reply.validate()?;
        let mut cycle = self
            .automation_mut()?
            .cycle
            .take()
            .ok_or(Error::Invalid("automation cycle not started"))?;
        // Failures are recorded and fence the affected source. They cannot silently
        // preserve an older ready observation, or publish half of an outcome pair.
        let result = self.observe_cycle(
            &mut cycle,
            reply,
            *received_ms,
            *age_ms,
            resolution_evidence.as_deref(),
        );
        cycle.last_fault = result.as_ref().err().map(ToString::to_string);
        if let Err(error) = result {
            for m in cycle.markets.values_mut().filter(|m| match &reply.request {
                LifecycleRequest::Discover { slug } => m.metadata.slug == *slug,
                LifecycleRequest::Resolve { condition } => m.metadata.condition == *condition,
            }) {
                m.session_ready = false;
                m.fault = Some(error.to_string());
            }
        }
        self.automation_mut()?.cycle = Some(cycle);
        Ok(())
    }
    fn observe_cycle(
        &mut self,
        cycle: &mut Cycle,
        reply: &LifecycleReply,
        received: u64,
        age: u64,
        evidence: Option<&pm_venue::ReceiptEvidence>,
    ) -> Result<()> {
        let state = self.automation_state()?;
        require(
            received > 0
                && received <= state.now
                && state.now.saturating_sub(received) <= METADATA_AGE_MS
                && age <= METADATA_AGE_MS,
            "automation stale discovery",
        )?;
        require(
            reply.status == 200 && reply.fault.is_none(),
            "automation discovery HTTP fault",
        )?;
        if let LifecycleRequest::Resolve { condition } = &reply.request {
            let market = cycle
                .markets
                .values_mut()
                .find(|m| m.metadata.condition == *condition)
                .ok_or(Error::Invalid("automation unbound resolution"))?;
            require(
                market.metadata.end_ns / 1_000_000 <= received,
                "automation early resolution",
            )?;
            let body = reply.body.as_bytes();
            let resolution = if let Some(evidence) = evidence {
                require(
                    state.config.wvm_btc5() || cycle.policy.dual_mm_btc5.is_some(),
                    "resolution fallback outside BTC5",
                )?;
                let height = pm_feeds::missing_binary_resolution_log(body, *condition)
                    .ok_or(Error::Invalid("resolution fallback block"))?;
                let providers = self
                    .primary
                    .balances
                    .as_ref()
                    .ok_or(Error::Invalid("resolution fallback providers"))?
                    .binding
                    .providers;
                let (index, timestamp, payouts) =
                    pm_venue::verify_binary_resolution(evidence, providers, *condition, height)?;
                let resolved = pm_feeds::parse_binary_resolution_with_log(
                    body,
                    &market.metadata,
                    evidence.transaction,
                    index,
                )?;
                require(
                    resolved.payouts_micros == payouts
                        && resolved.at_ns / 1_000_000_000 == timestamp,
                    "resolution indexer and chain differ",
                )?;
                Some(resolved)
            } else {
                cycle.policy.resolution(body, &market.metadata)?
            };
            if let Some(old) = &market.resolution {
                if resolution
                    .as_ref()
                    .is_none_or(|r| r.payouts_micros != old.payouts_micros)
                {
                    cycle.halted = true;
                    return Err(Error::Invalid("automation conflicting resolution"));
                }
            }
            if let Some(resolution) = resolution {
                require(
                    resolution.at_ns >= market.metadata.end_ns
                        && received
                            .checked_mul(1_000_000)
                            .is_some_and(|n| resolution.at_ns <= n),
                    "automation resolution causality",
                )?;
                if market.resolution.is_none() {
                    market.resolution = Some(resolution);
                }
                market.closed_seen = true;
            }
            market.fault = None;
            return Ok(());
        }
        require(
            evidence.is_none(),
            "resolution evidence must bind a resolution reply",
        )?;
        require(
            cycle.policy.discovery(received)?.contains(&reply.request)
                && cycle.policy.discovery(state.now)?.contains(&reply.request),
            "automation discovery window",
        )?;
        let LifecycleRequest::Discover { slug } = &reply.request else {
            return Err(Error::Invalid("automation discovery request"));
        };
        let data =
            pm_feeds::discover_market(reply.body.as_bytes(), &cycle.policy.gamma_origin, slug)?;
        let fee_rate_ppm = if state.config.wvm_btc5() {
            Some(state.config.params.fee_rate_ppt / 1_000_000)
        } else {
            cycle
                .policy
                .dual_mm_btc5
                .as_ref()
                .map(|trial| i64::from(trial.fee_rate_ppm))
        };
        if let Some(fee_rate_ppm) = fee_rate_ppm {
            let raw: serde_json::Value = serde_json::from_str(&reply.body)?;
            let fee = raw
                .get("feeSchedule")
                .ok_or(Error::Invalid("BTC5 fee schedule missing"))?;
            let rate = |key: &str| -> Option<i64> {
                let n = fee.get(key)?;
                let decimal = n.as_number()?.to_string();
                pm_types::Micros::from_decimal_str(&decimal)
                    .ok()
                    .map(pm_types::Micros::micros)
            };
            require(
                raw.get("feesEnabled").and_then(serde_json::Value::as_bool) == Some(true)
                    && fee.get("exponent").and_then(serde_json::Value::as_u64) == Some(1)
                    && fee.get("takerOnly").and_then(serde_json::Value::as_bool) == Some(true)
                    && fee
                        .get("makerRate")
                        .is_none_or(|_| rate("makerRate") == Some(0))
                    && rate("rate") == Some(fee_rate_ppm),
                "BTC5 verified fee schedule differs",
            )?;
        }
        require(
            data.route == self.market_route()?,
            "automation discovery settlement route",
        )?;
        let market = cycle.policy.market(&data)?;
        if let Some(old) = cycle.markets.get(&market.id) {
            let same = old.metadata.slug == data.slug
                && old.metadata.condition == data.condition
                && old.metadata.instruments == data.instruments
                && old.metadata.labels == data.labels
                && old.metadata.route == data.route
                && old.metadata.start_ns == data.start_ns
                && old.metadata.end_ns == data.end_ns
                && cycle
                    .policy
                    .accepts_depth_tick(market.tick_pips, old.metadata.tick_pips)
                && old.metadata.minimum_micros == data.minimum_micros;
            if !same {
                cycle.halted = true;
                return Err(Error::Invalid("automation discovery identity changed"));
            }
        }
        if cycle.markets.iter().any(|(id, old)| {
            *id != market.id
                && (old.metadata.slug == data.slug
                    || old.metadata.condition == data.condition
                    || old
                        .metadata
                        .instruments
                        .iter()
                        .any(|t| data.instruments.contains(t)))
        }) {
            cycle.halted = true;
            return Err(Error::Invalid("automation conflicting discovery identity"));
        }
        if let Some(old) = state.config.markets.iter().find(|m| m.id == market.id) {
            if old != &market {
                cycle.halted = true;
                return Err(Error::Invalid("automation configured market differs"));
            }
        } else {
            require(
                data.active
                    && data.accepting
                    && data.order_book
                    && !data.closed
                    && data.closed_at_ns.is_none(),
                "automation inactive admission",
            )?;
            let mut config = state.config.clone();
            config.markets.push(market.clone());
            config.check_automation()?;
            let mut assets = Vec::new();
            for leg in [Leg::Up, Leg::Down] {
                let token = market.token(leg)?;
                require(
                    self.instrument(token).is_err(),
                    "automation duplicate instrument",
                )?;
                assets.push(
                    crate::instruments::Config {
                        token: if leg == Leg::Up {
                            market.up.clone()
                        } else {
                            market.down.clone()
                        },
                        tick: format!("0.{:04}", market.tick_pips),
                    }
                    .state()?,
                );
            }
            require(
                self.instrument_ids().count().saturating_add(assets.len())
                    <= crate::instruments::LIMIT,
                "automation instrument capacity",
            )?;
            // Admission is the last fallible phase. A nested snapshot makes both
            // registrations atomic even when an invalid ledger state is detected.
            let mut next = self.automation_snapshot()?;
            for asset in assets {
                next.execution.register(asset.id)?;
                next.additional.insert(asset.id, asset);
            }
            let next_state = next.automation_mut()?;
            next_state.config = config;
            next_state
                .books
                .insert(market.id, [Book::default(), Book::default()]);
            *self = next;
        }
        let closed_seen = data.closed
            || data.closed_at_ns.is_some()
            || cycle
                .markets
                .get(&market.id)
                .is_some_and(|old| old.closed_seen);
        let resolution = cycle
            .markets
            .get(&market.id)
            .and_then(|m| m.resolution.clone());
        cycle.markets.insert(
            market.id,
            Tracked {
                resolution,
                metadata: data,
                observed_ms: received,
                session_ready: true,
                closed_seen,
                fault: None,
            },
        );
        Ok(())
    }
    pub fn cycle_metadata(&self, token: InstrumentId, now: u64) -> Result<Option<MarketMeta>> {
        let Some(state) = &self.automation else {
            return Ok(None);
        };
        let Some(cycle) = &state.cycle else {
            return Ok(None);
        };
        let market = state
            .config
            .markets
            .iter()
            .find(|m| {
                [Leg::Up, Leg::Down]
                    .iter()
                    .any(|leg| m.token(*leg).is_ok_and(|id| id == token))
            })
            .ok_or(Error::Invalid("automation cycle unbound instrument"))?;
        Ok(Some(cycle.meta(market.id, token, now)?))
    }
    pub(super) fn cycle_window(&self, market: u64, leg: Leg, kind: OrderType) -> bool {
        let Ok(state) = self.automation_state() else {
            return false;
        };
        if state.cycle.is_none() {
            return true;
        }
        let Some(bounds) = self.clock.as_ref().and_then(|c| c.bounds()) else {
            return false;
        };
        state
            .market(market)
            .and_then(|m| m.token(leg))
            .and_then(|t| self.cycle_metadata(t, state.now))
            .is_ok_and(|m| m.is_some_and(|m| pm_oms::check_market_window(m, bounds, kind).is_ok()))
    }
    pub(super) fn check_cycle_order(&self, input: &crate::model::Input, now: u64) -> Result<()> {
        if self.automation.as_ref().is_none_or(|s| s.cycle.is_none()) {
            return Ok(());
        }
        let metadata = self
            .cycle_metadata(input.intent()?.instrument(), now)?
            .ok_or(Error::Invalid("automation cycle metadata held"))?;
        let clock = self
            .clock
            .as_ref()
            .ok_or(Error::Invalid("automation cycle clock held"))?;
        let at_ms = clock.as_of_ns / 1_000_000;
        require(
            at_ms <= now && now.saturating_sub(at_ms) <= 2000,
            "automation cycle clock held",
        )?;
        let bounds = clock
            .bounds()
            .ok_or(Error::Invalid("automation cycle clock held"))?;
        pm_oms::check_market(input.intent()?, metadata, bounds)
            .map_err(|_| Error::Invalid("automation cycle order held"))
    }
}
