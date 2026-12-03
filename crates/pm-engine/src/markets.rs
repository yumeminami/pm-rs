//! Journal-owned metadata and LocalPolicy decisions use recorded clock facts.
use crate::{
    model::{Account, Input},
    require, Error, Result,
};
use pm_feeds::{MarketBinding, MarketFault, MarketObservation, Route};
use pm_types::InstrumentId;
use pm_venue::TimePoint;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Hold {
    Pending,
    Read,
    Unsupported,
    Context,
    Clock,
    Closed,
    NotStarted,
    Deadline,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Anchor {
    condition: [u8; 32],
    route: Route,
    start_ns: u64,
    end_ns: u64,
    other: [u8; 32],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OrderDecision {
    pub id: u64,
    pub input_sha256: [u8; 32],
    pub allowed: bool,
    pub reason: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tracking {
    pub binding: MarketBinding,
    pub generation: u64,
    clock_generation: u64,
    pending: bool,
    last: Option<MarketObservation>,
    anchor: Option<Anchor>,
    closed_seen: bool,
    fault: Option<Hold>,
    parse_lenient_count: u64,
    point: Option<TimePoint>,
    pub last_order: Option<OrderDecision>,
}
impl Tracking {
    pub(crate) fn is_btc5(&self) -> bool {
        self.last
            .as_ref()
            .and_then(|observation| observation.data.as_ref())
            .is_some_and(|market| market.slug.starts_with("btc-updown-5m-"))
    }

    pub fn ready(&self) -> bool {
        !self.pending
            && self.fault.is_none()
            && self.last.as_ref().is_some_and(|v| v.data.is_some())
    }
    pub fn view(&self, ready: bool) -> serde_json::Value {
        serde_json::json!({"gate":if ready{"Checked"}else{"Held"},"state":self})
    }
    pub fn meta(&self) -> Result<pm_types::MarketMeta> {
        Ok(self
            .last
            .as_ref()
            .and_then(|v| v.data.as_ref())
            .ok_or(Error::Invalid("market data unavailable"))?
            .core(&self.binding)?)
    }
    fn evaluate(
        &mut self,
        account: &Account,
        clock_generation: u64,
        point: Option<TimePoint>,
    ) -> Result<()> {
        let clock = account
            .clock
            .as_ref()
            .ok_or(Error::Invalid("market requires clock"))?;
        require(
            clock.generation == clock_generation,
            "market clock generation",
        )?;
        if let Some(point) = point {
            require(point == clock.last_point(), "market clock point")?;
        }
        self.point = point;
        self.fault = Some(Hold::Read);
        let Some(data) = self.last.as_ref().and_then(|o| o.data.as_ref()) else {
            return Ok(());
        };
        self.fault = Some(Hold::Unsupported);
        let Ok(meta) = data.core(&self.binding) else {
            return Ok(());
        };
        if data.route != account.market_route()? {
            return Ok(());
        }
        let other = *data
            .instruments
            .get(if data.selected == 0 { 1 } else { 0 })
            .ok_or(Error::Invalid("market opposite outcome"))?;
        let anchor = Anchor {
            condition: data.condition,
            route: data.route,
            start_ns: meta.start_ns,
            end_ns: meta.end_ns,
            other,
        };
        if self.anchor.as_ref().is_some_and(|old| *old != anchor) {
            self.fault = Some(Hold::Context);
            return Ok(());
        }
        self.anchor = Some(anchor);
        self.closed_seen |= meta.closed || meta.closed_at_ns.is_some();
        if self.closed_seen {
            self.fault = Some(Hold::Closed);
            return Ok(());
        }
        self.fault = Some(Hold::Clock);
        if self.clock_generation != clock_generation || point.is_none() {
            return Ok(());
        }
        let Some(bounds) = clock.bounds() else {
            return Ok(());
        };
        self.fault = match pm_oms::check_market_window(meta, bounds, pm_types::OrderType::Fak) {
            Ok(()) => None,
            Err(pm_oms::MarketRejection::Closed) => Some(Hold::Closed),
            Err(pm_oms::MarketRejection::NotStarted) => Some(Hold::NotStarted),
            Err(pm_oms::MarketRejection::Deadline) => Some(Hold::Deadline),
            Err(_) => Some(Hold::Unsupported),
        };
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub enum Event {
    Bind {
        binding: MarketBinding,
    },
    Begin {
        generation: u64,
        clock_generation: u64,
    },
    Round {
        generation: u64,
        observation: MarketObservation,
        point: Option<TimePoint>,
    },
    Check {
        generation: u64,
        clock_generation: u64,
        point: Option<TimePoint>,
        order: Option<Input>,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<[u8; 32]>,
    pub market: Event,
    decision: Tracking,
}
impl Account {
    pub(crate) fn market_route(&self) -> Result<Route> {
        let exchange = format!("0x{}", hex::encode(self.identity.exchange));
        if exchange.eq_ignore_ascii_case(pm_venue::CTF_EXCHANGE) {
            Ok(Route::Ctf)
        } else if exchange.eq_ignore_ascii_case(pm_venue::NEG_RISK_EXCHANGE) {
            Ok(Route::NegRiskCtf)
        } else if exchange.eq_ignore_ascii_case(pm_venue::EXCHANGE_V3) {
            Ok(Route::PositionManager)
        } else {
            Err(Error::Invalid("unsupported market settlement"))
        }
    }
    pub fn market_ready(&self) -> bool {
        self.market_ready_for(self.primary.id).unwrap_or(false)
    }
    pub fn market_ready_for(&self, instrument: InstrumentId) -> Result<bool> {
        Ok(self
            .instrument(instrument)?
            .market
            .as_ref()
            .is_none_or(|market| {
                market.ready()
                    && self.clock.as_ref().is_some_and(|clock| {
                        market.clock_generation == clock.generation
                            && clock.bounds().is_some_and(|bounds| {
                                market.meta().is_ok_and(|meta| {
                                    pm_oms::check_market_window(
                                        meta,
                                        bounds,
                                        pm_types::OrderType::Fak,
                                    )
                                    .is_ok()
                                })
                            })
                    })
            }))
    }
    pub fn market_order_allowed(&self, input: &Input) -> Result<()> {
        let Some(market) = &self.instrument(self.input_instrument(input)?)?.market else {
            return Ok(());
        };
        let clock = self
            .clock
            .as_ref()
            .ok_or(Error::Invalid("market requires clock"))?;
        let digest = pm_codec::sha256(&serde_json::to_vec(input)?);
        require(
            market.ready()
                && market.clock_generation == clock.generation
                && market.point == Some(clock.last_point())
                && market
                    .last_order
                    .as_ref()
                    .is_some_and(|d| d.id == input.id && d.allowed && d.input_sha256 == digest),
            "market order decision unavailable",
        )?;
        pm_oms::check_market(
            input.intent()?,
            market.meta()?,
            clock.bounds().ok_or(Error::Invalid("market clock held"))?,
        )
        .map_err(|_| Error::Invalid("market LocalPolicy rejected"))
    }
    fn next_market(&self, instrument: InstrumentId, event: &Event) -> Result<Tracking> {
        require(
            self.opening.version >= 4 && self.clock.is_some(),
            "market requires authenticated account and clock",
        )?;
        if let Event::Bind { binding } = event {
            require(
                self.instrument(instrument)?.market.is_none(),
                "market already bound",
            )?;
            binding.validate()?;
            require(
                binding.instrument == instrument.bytes(),
                "market/account instrument",
            )?;
            return Ok(Tracking {
                binding: binding.clone(),
                generation: 0,
                clock_generation: 0,
                pending: false,
                last: None,
                anchor: None,
                closed_seen: false,
                fault: Some(Hold::Pending),
                parse_lenient_count: 0,
                point: None,
                last_order: None,
            });
        }
        let mut next = self
            .instrument(instrument)?
            .market
            .clone()
            .ok_or(Error::Invalid("market not bound"))?;
        match event {
            Event::Begin {
                generation,
                clock_generation,
            } => {
                require(
                    next.generation.checked_add(1) == Some(*generation)
                        && self
                            .clock
                            .as_ref()
                            .is_some_and(|c| c.generation == *clock_generation),
                    "market generation",
                )?;
                next.generation = *generation;
                next.clock_generation = *clock_generation;
                next.pending = true;
                next.last = None;
                next.point = None;
                next.last_order = None;
                next.fault = Some(Hold::Pending);
            }
            Event::Round {
                generation,
                observation,
                point,
            } => {
                require(
                    next.pending && *generation == next.generation,
                    "market round context",
                )?;
                observation.validate(&next.binding)?;
                if observation.fault == Some(MarketFault::Parse) {
                    next.parse_lenient_count = next
                        .parse_lenient_count
                        .checked_add(1)
                        .ok_or(Error::Invalid("market parse counter overflow"))?;
                }
                next.pending = false;
                next.last = Some(observation.clone());
                next.evaluate(self, next.clock_generation, *point)?;
            }
            Event::Check {
                generation,
                clock_generation,
                point,
                order,
            } => {
                require(
                    !next.pending && next.last.is_some() && *generation == next.generation,
                    "market check context",
                )?;
                next.evaluate(self, *clock_generation, *point)?;
                next.last_order = None;
                if let Some(input) = order {
                    if self.opening.version == 6 {
                        require(
                            !input
                                .intent()
                                .is_ok_and(|intent| intent.instrument() != instrument),
                            "market check instrument differs",
                        )?;
                    }
                    let reason = if let Some(fault) = next.fault {
                        Some(format!("{fault:?}"))
                    } else {
                        let bounds = self
                            .clock
                            .as_ref()
                            .and_then(|c| c.bounds())
                            .ok_or(Error::Invalid("market clock unavailable"))?;
                        match input.intent() {
                            Ok(intent)
                                if self.identity.positions()?.check_intent(intent).is_err() =>
                            {
                                Some("CollateralBudgetUnsupported".into())
                            }
                            Ok(intent) => pm_oms::check_market(intent, next.meta()?, bounds)
                                .err()
                                .map(|e| format!("{e:?}")),
                            Err(_) => Some("InvalidInput".into()),
                        }
                    };
                    next.last_order = Some(OrderDecision {
                        id: input.id,
                        input_sha256: pm_codec::sha256(&serde_json::to_vec(input)?),
                        allowed: reason.is_none(),
                        reason,
                    });
                }
            }
            Event::Bind { .. } => return Err(Error::Invalid("duplicate market binding")),
        }
        Ok(next)
    }
    pub fn plan_market_for(&self, instrument: InstrumentId, event: Event) -> Result<Record> {
        Ok(Record {
            instrument: self.scope(instrument)?,
            decision: self.next_market(instrument, &event)?,
            market: event,
        })
    }
    pub fn apply_market(&mut self, record: &Record) -> Result<()> {
        let instrument = self.scoped_instrument(record.instrument)?;
        let next = self.next_market(instrument, &record.market)?;
        require(
            next == record.decision,
            "market decision differs from evidence",
        )?;
        self.instrument_mut(instrument)?.market = Some(next);
        Ok(())
    }
}
