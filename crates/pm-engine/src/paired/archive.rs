//! Settled-market working-set retirement; the durable owner supplies historical facts.
use super::{
    add,
    config::{Leg, Market},
    cycle::Tracked,
    plus,
    retention::Retirement,
    state::{key, Event, Finality, Input, Row, State, EXECUTION_LIMIT},
};
use crate::{require, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub ordinal: u64,
    pub market: u64,
    pub sha256: [u8; 32],
}
#[derive(Clone, Debug, Serialize)]
pub(super) struct History {
    pub markets: u64,
    pub executions: u64,
    pub last_execution: u64,
    pub realized_micros: i64,
    pub chain: [u8; 32],
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Capsule {
    pub version: u8,
    pub ordinal: u64,
    pub input_sequence: u64,
    pub at_ms: u64,
    pub market: Market,
    pub tracked: Tracked,
    pub executions: Vec<Row>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub(super) enum Key {
    Market(u64),
    Slug(String),
    Condition([u8; 32]),
    Instrument([u8; 32]),
    Execution(u64),
    Ordinal(u64),
}
impl Key {
    pub fn hash(&self) -> Result<[u8; 32]> {
        let mut bytes = b"paired-archive-key-1\0".to_vec();
        bytes.extend(serde_json::to_vec(self)?);
        Ok(pm_codec::sha256(&bytes))
    }
    pub fn matches(&self, c: &Capsule) -> Result<bool> {
        Ok(match self {
            Self::Market(id) => c.market.id == *id,
            Self::Slug(slug) => c.tracked.metadata.slug == *slug,
            Self::Condition(id) => c.tracked.metadata.condition == *id,
            Self::Instrument(id) => [Leg::Up, Leg::Down]
                .iter()
                .any(|leg| c.market.token(*leg).is_ok_and(|t| t.bytes() == *id)),
            Self::Execution(id) => c.executions.iter().any(|row| row.id == *id),
            Self::Ordinal(id) => c.ordinal == *id,
        })
    }
}
pub(super) fn admission_keys(m: &pm_feeds::MarketData) -> Result<Vec<Key>> {
    let id =
        m.id.parse()
            .map_err(|_| Error::Invalid("paired archive market id"))?;
    let mut keys = vec![
        Key::Market(id),
        Key::Slug(m.slug.clone()),
        Key::Condition(m.condition),
    ];
    require(
        m.instruments.len() == 2,
        "paired archive binary instruments",
    )?;
    keys.extend(m.instruments.iter().copied().map(Key::Instrument));
    Ok(keys)
}
impl Capsule {
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        require(
            bytes.len() <= super::archive_store::VALUE_LIMIT,
            "paired archive capsule bound",
        )?;
        Ok(bytes)
    }
    pub fn record(&self) -> Result<Record> {
        Ok(Record {
            ordinal: self.ordinal,
            market: self.market.id,
            sha256: pm_codec::sha256(&self.bytes()?),
        })
    }
    pub fn keys(&self) -> Result<Vec<[u8; 32]>> {
        let mut keys = admission_keys(&self.tracked.metadata)?;
        keys.push(Key::Ordinal(self.ordinal));
        keys.extend(self.executions.iter().map(|row| Key::Execution(row.id)));
        keys.iter().map(Key::hash).collect()
    }
}
/// These facts are supplied only after the owner verifies its replay-derived
/// index. They are never accepted from an input file or serialized log context.
#[derive(Default)]
pub(super) struct Historical {
    pub input_hash: Option<[u8; 32]>,
    pub collision: bool,
    pub condition: Option<Capsule>,
    pub execution: Option<Row>,
}
impl Historical {
    pub fn check(&self, state: &State, event: &Event) -> Result<()> {
        if state.history.is_some()
            && matches!(
                event.input,
                Input::CycleReply { .. } | Input::Finality { .. }
            )
        {
            require(
                self.input_hash == Some(super::owner::hash(event)?),
                "paired historical context missing/mismatched",
            )?;
        }
        Ok(())
    }
}
impl State {
    pub(super) fn execution_count(&self) -> Result<u64> {
        Ok(self.history.as_ref().map_or_else(
            || self.rows.last().map_or(0, |r| r.id),
            |h| h.last_execution,
        ))
    }
    pub(super) fn settled_market_count(&self) -> Result<u64> {
        add(
            self.history.as_ref().map_or(0, |h| h.markets),
            u64::try_from(self.cycle.as_ref().map_or(0, |c| {
                c.markets.values().filter(|m| m.payout.is_some()).count()
            }))
            .map_err(|_| Error::Invalid("paired payout count"))?,
        )
    }
    pub(super) fn realized(&self) -> Result<i64> {
        plus(
            self.cycle.as_ref().map_or(Ok(0), |c| c.realized())?,
            self.history.as_ref().map_or(0, |h| h.realized_micros),
        )
    }
    fn archive_eligible(&self, id: u64) -> bool {
        self.cycle
            .as_ref()
            .and_then(|c| c.markets.get(&id))
            .is_some_and(|m| m.payout.is_some())
            && self
                .execution
                .orders()
                .values()
                .all(|o| o.spec.market != id || !o.active())
            && self
                .sources
                .as_ref()
                .is_none_or(|s| s.books.iter().all(|b| b.binding.market != id))
            && self
                .rows
                .iter()
                .filter(|r| r.market == id)
                .all(|r| r.status != Finality::Provisional)
    }
    pub(super) fn archive_candidate(&self) -> Option<u64> {
        if self.config.markets.len() < 64 && self.rows.len() < EXECUTION_LIMIT / 2 {
            return None;
        }
        let waiting = self
            .execution
            .orders()
            .values()
            .filter(|o| o.core().waiting())
            .map(|o| o.spec.id)
            .min()
            .unwrap_or(self.next_id);
        self.cycle.as_ref()?.markets.keys().copied().find(|id| {
            self.archive_eligible(*id)
                && self
                    .execution
                    .orders()
                    .values()
                    .filter(|o| o.spec.market == *id)
                    .all(|o| o.spec.id < waiting)
        })
    }
    pub(super) fn retirement_for_archive(&self, market: Option<u64>) -> Option<Retirement> {
        let ordinary = self.retirement();
        let needed = market.and_then(|id| {
            self.execution
                .orders()
                .values()
                .filter(|o| o.spec.market == id)
                .map(|o| o.spec.id)
                .max()
        });
        let cut = ordinary
            .as_ref()
            .map(|r| r.through)
            .into_iter()
            .chain(needed)
            .max()?;
        self.retirement_through(cut)
    }
    pub(super) fn capsule(&self, id: u64) -> Result<Capsule> {
        require(
            self.archive_eligible(id)
                && self
                    .execution
                    .orders()
                    .values()
                    .all(|o| o.spec.market != id),
            "paired archive eligibility",
        )?;
        let cycle = self
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("paired archive cycle"))?;
        let value = Capsule {
            version: 1,
            ordinal: add(self.history.as_ref().map_or(0, |h| h.markets), 1)?,
            input_sequence: self.sequence,
            at_ms: self.now,
            market: self.market(id)?.clone(),
            tracked: cycle
                .markets
                .get(&id)
                .ok_or(Error::Invalid("paired archive market"))?
                .clone(),
            executions: self
                .rows
                .iter()
                .filter(|r| r.market == id)
                .cloned()
                .collect(),
        };
        value.bytes()?;
        Ok(value)
    }
    pub(super) fn archive(&mut self, c: &Capsule) -> Result<()> {
        require(self.capsule(c.market.id)? == *c, "paired archive contents")?;
        let ids = [c.market.token(Leg::Up)?, c.market.token(Leg::Down)?];
        let retired = self.execution.retire_redeemed(&ids)?;
        require(
            retired.trades.len() == c.executions.len() && retired.inventories.len() == 2,
            "paired archive ledger evidence count",
        )?;
        let expected: BTreeMap<_, _> = c
            .executions
            .iter()
            .map(|row| Ok((row.key()?, row)))
            .collect::<Result<_>>()?;
        require(
            expected.len() == c.executions.len(),
            "paired archive execution key uniqueness",
        )?;
        for (key, trade) in &retired.trades {
            let row = expected
                .get(key)
                .ok_or(Error::Invalid("paired archive ledger identity"))?;
            require(
                trade.instrument() == c.market.token(row.leg)?
                    && trade.trade().execution() == row.execution()?
                    && trade.trade().state()
                        == Some(if row.status == Finality::Final {
                            pm_ledger::Settlement::Final
                        } else {
                            pm_ledger::Settlement::Reversed
                        }),
                "paired archive ledger execution",
            )?;
        }
        require(
            retired
                .inventories
                .iter()
                .all(|(_, _, fees)| fees.micros() == 0),
            "paired unexpected share fee archive",
        )?;
        let payout = c
            .tracked
            .payout
            .as_ref()
            .ok_or(Error::Invalid("paired archive payout"))?;
        let resolution = c
            .tracked
            .resolution
            .as_ref()
            .ok_or(Error::Invalid("paired archive resolution"))?;
        let shares = [payout.up_shares, payout.down_shares];
        let mut paid = 0;
        for ((id, shares), rate) in ids.into_iter().zip(shares).zip(resolution.payouts_micros) {
            let (_, redemption, _) = retired
                .inventories
                .iter()
                .find(|(token, _, _)| *token == id)
                .ok_or(Error::Invalid("paired archive redemption identity"))?;
            require(
                redemption.shares_micros == shares && redemption.payout_micros == rate,
                "paired archive redemption terms",
            )?;
            paid = plus(paid, redemption.cash_micros)?;
        }
        require(paid == payout.cash_micros, "paired archive redemption cash")?;
        let mut h = self.history.clone().unwrap_or(History {
            markets: 0,
            executions: 0,
            last_execution: self.execution_count()?,
            realized_micros: 0,
            chain: [0; 32],
        });
        let mut chain = h.chain.to_vec();
        chain.extend_from_slice(&c.record()?.sha256);
        h.chain = pm_codec::sha256(&chain);
        h.markets = c.ordinal;
        h.executions = add(
            h.executions,
            u64::try_from(c.executions.len())
                .map_err(|_| Error::Invalid("paired archive count"))?,
        )?;
        h.realized_micros = plus(h.realized_micros, payout.realized_micros)?;
        self.rows.retain(|r| r.market != c.market.id);
        self.config.markets.retain(|m| m.id != c.market.id);
        self.cycle
            .as_mut()
            .ok_or(Error::Invalid("paired archive cycle"))?
            .markets
            .remove(&c.market.id);
        for leg in [Leg::Up, Leg::Down] {
            self.venues.remove(&key(c.market.id, leg));
        }
        self.valuations.retain(|v| v.market != c.market.id);
        require(
            h.last_execution
                == add(
                    h.executions,
                    u64::try_from(self.rows.len())
                        .map_err(|_| Error::Invalid("paired archive count"))?,
                )?,
            "paired archive lifetime count",
        )?;
        self.history = Some(h);
        Ok(())
    }
}
