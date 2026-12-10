//! Durable external-tool outbox; only verified receipts can complete or fund it.
//! See AUTOMATION_REDEMPTION.md. Empty state preserves old summary/digest bytes.
use crate::{model::Account, require, Error, Result};
use pm_types::{InstrumentId, Micros};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Position {
    pub instrument: [u8; 32],
    pub shares_micros: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub market: u64,
    pub condition: [u8; 32],
    pub wallet: [u8; 20],
    pub exchange: [u8; 20],
    pub instruments: [[u8; 32]; 2],
    pub created_at: u64,
    pub positions: Vec<Position>,
}
impl Request {
    fn covered_by(&self, receipt: &pm_venue::ConfirmedRedemption) -> bool {
        self.positions.iter().all(|p| {
            receipt
                .positions
                .iter()
                .any(|r| r.instrument == p.instrument && r.shares_micros == p.shares_micros)
        })
    }
    pub fn key(&self) -> Result<[u8; 32]> {
        Ok(pm_codec::sha256(&serde_json::to_vec(&(
            "external-redemption-request-v1",
            self,
        ))?))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    pub transaction: [u8; 32],
    pub at: u64,
    pub uid: u32,
    pub approval: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Work {
    pub key: [u8; 32],
    pub request: Request,
    pub submitted: Option<Submission>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub redemption_work_version: u8,
    pub event: Event,
}
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "redemption_work",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(crate) enum Event {
    Request {
        request: Request,
    },
    Result {
        key: [u8; 32],
        submitted: Submission,
    },
}
impl Account {
    pub(crate) fn redemption_request(&self, market: u64, at: u64) -> Result<Request> {
        let cycle = self
            .automation
            .as_ref()
            .and_then(|s| s.cycle.as_ref())
            .ok_or(Error::Invalid("redemption needs automatic cycle"))?;
        let tracked = cycle
            .markets
            .get(&market)
            .ok_or(Error::Invalid("redemption unknown market"))?;
        let resolution = tracked
            .resolution
            .as_ref()
            .ok_or(Error::Invalid("redemption unresolved market"))?;
        require(
            !cycle.halted
                && !self.alarm
                && !self.financial_pending()
                && tracked.metadata.route == pm_feeds::Route::PositionManager
                && self.identity.positions()? == pm_venue::PositionLedger::PositionManager
                && at.checked_mul(1000).is_some_and(|ms| {
                    ms >= (resolution.at_ns / 1_000_000)
                        .saturating_add(cycle.policy.settlement_delay_ms)
                }),
            "redemption market or financial work held",
        )?;
        let mut positions = Vec::new();
        for order in self.execution.orders().values().filter(|o| {
            tracked
                .metadata
                .instruments
                .contains(&o.intent.instrument().bytes())
        }) {
            require(
                order.terminal() && !order.pending(),
                "redemption market has unfinished orders",
            )?;
            require(
                match order.hold()? {
                    pm_risk::Hold::Cash(n) => n.micros() == 0,
                    pm_risk::Hold::Shares(n) => n.is_none(),
                },
                "redemption market has reservations",
            )?;
        }
        for token in tracked.metadata.instruments {
            let id = InstrumentId::new(token)?;
            let ledger = self.execution.book().ledger(id)?;
            let shares = ledger.settled_shares().micros();
            if shares == 0 {
                continue;
            }
            let tracking = self
                .instrument(id)?
                .balances
                .as_ref()
                .ok_or(Error::Invalid("redemption balance binding"))?;
            let sample = tracking
                .state
                .snapshot()
                .last
                .ok_or(Error::Invalid("redemption missing balance"))?;
            require(
                shares > 0
                    && self.redemption_balances.contains(&id)
                    && tracking.state.gate() == pm_reconcile::Gate::Open
                    && at
                        .checked_sub(sample.observed_at)
                        .is_some_and(|age| age <= 30)
                    && sample.balances.shares == shares
                    && self
                        .balance_budget_for(id)?
                        .is_some_and(|b| b.shares == shares),
                "redemption balance not fresh or whole",
            )?;
            positions.push(Position {
                instrument: token,
                shares_micros: shares,
            });
        }
        require(!positions.is_empty(), "redemption has no inventory")?;
        positions.sort_by_key(|p| p.instrument);
        let amounts = positions
            .iter()
            .map(|p| {
                Ok((
                    InstrumentId::new(p.instrument)?,
                    Micros::new(p.shares_micros),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        self.execution
            .preview_conversion(&amounts, Micros::new(0))?;
        Ok(Request {
            market,
            condition: tracked.metadata.condition,
            wallet: self.identity.maker,
            exchange: self.identity.exchange,
            instruments: tracked.metadata.instruments,
            created_at: at,
            positions,
        })
    }
    pub(crate) fn redemption_work(&self, key: [u8; 32]) -> Result<&Work> {
        self.redemption_work
            .values()
            .find(|w| w.key == key)
            .ok_or(Error::Invalid("unknown redemption request"))
    }
    pub(crate) fn redemption_complete(&self, work: &Work) -> bool {
        work.request.positions.iter().all(|p| {
            self.redemptions.iter().any(|r| {
                r.automatic
                    && r.positions.iter().any(|converted| {
                        converted.instrument == p.instrument
                            && converted.shares_micros == p.shares_micros
                    })
            })
        }) || work.submitted.as_ref().is_some_and(|s| {
            self.redemptions
                .iter()
                .any(|r| r.transaction == s.transaction && work.request.covered_by(r))
        })
    }
    pub(crate) fn validate_redemption_work(&self, record: &Record) -> Result<()> {
        require(
            record.redemption_work_version == 1,
            "redemption work version",
        )?;
        match &record.event {
            Event::Request { request } => {
                require(
                    self.redemption_work.len() < 128
                        && !self.redemption_work.contains_key(&request.market)
                        && self.redemption_request(request.market, request.created_at)? == *request,
                    "redemption request differs from account",
                )?;
            }
            Event::Result { key, submitted } => {
                let work = self.redemption_work(*key)?;
                require(
                    submitted.transaction != [0; 32]
                        && submitted.at >= work.request.created_at
                        && pm_ctl::valid_id(&submitted.approval)
                        && self
                            .redemptions
                            .iter()
                            .find(|r| r.transaction == submitted.transaction)
                            .is_none_or(|r| work.request.covered_by(r))
                        && work
                            .submitted
                            .as_ref()
                            .is_none_or(|s| s.transaction == submitted.transaction),
                    "redemption result identity or approval",
                )?;
            }
        }
        Ok(())
    }
    pub(crate) fn apply_redemption_work(&mut self, record: &Record) -> Result<()> {
        self.validate_redemption_work(record)?;
        match &record.event {
            Event::Request { request } => {
                let key = request.key()?;
                self.redemption_work.insert(
                    request.market,
                    Work {
                        key,
                        request: request.clone(),
                        submitted: None,
                    },
                );
            }
            Event::Result { key, submitted } => {
                let market = self.redemption_work(*key)?.request.market;
                let work = self
                    .redemption_work
                    .get_mut(&market)
                    .ok_or(Error::Invalid("redemption work disappeared"))?;
                if work.submitted.is_none() {
                    work.submitted = Some(submitted.clone());
                }
            }
        }
        Ok(())
    }
    pub(crate) fn redemption_exports(&self, at: u64) -> serde_json::Value {
        let rows: Vec<_> = self
            .redemption_work
            .values()
            .filter(|w| {
                if w.submitted.is_some() {
                    return false;
                }
                self.redemption_request(w.request.market, at)
                    .is_ok_and(|mut fresh| {
                        fresh.created_at = w.request.created_at;
                        fresh == w.request
                    })
            })
            .map(|w| serde_json::json!({"request_id":hex::encode(w.key),"request":w.request}))
            .collect();
        serde_json::json!({"version":1,"requests":rows})
    }
    pub(crate) fn redemption_work_view(&self) -> Vec<serde_json::Value> {
        self.redemption_work.values().map(|w| serde_json::json!({
            "request_id":hex::encode(w.key),"request":w.request,"submitted":w.submitted,
            "status":if self.redemption_complete(w) {"confirmed"} else if w.submitted.is_some() {"receipt_pending"} else {"requested"}
        })).collect()
    }
    pub(crate) fn requested_redemption(
        &self,
        key: [u8; 32],
        receipt: &pm_venue::ConfirmedRedemption,
    ) -> Result<()> {
        let work = self.redemption_work(key)?;
        require(
            work.submitted
                .as_ref()
                .is_some_and(|s| s.transaction == receipt.transaction)
                && work.request.positions.iter().all(|p| {
                    receipt
                        .positions
                        .iter()
                        .any(|r| r.instrument == p.instrument && r.shares_micros == p.shares_micros)
                }),
            "redemption receipt differs from request",
        )
    }
    pub(crate) fn check_redemption_work_receipt(
        &self,
        receipt: &pm_venue::ConfirmedRedemption,
    ) -> Result<()> {
        for work in self.redemption_work.values().filter(|w| {
            w.request.positions.iter().any(|p| {
                receipt
                    .positions
                    .iter()
                    .any(|r| r.instrument == p.instrument)
            })
        }) {
            if receipt.automatic && work.submitted.is_none() {
                // The venue can convert either leg independently before an external
                // worker submits our request. The ledger checks its full inventory.
                continue;
            }
            self.requested_redemption(work.key, receipt)?;
        }
        Ok(())
    }
    pub(crate) fn redemption_requested(&self, instrument: InstrumentId) -> bool {
        self.redemption_work
            .values()
            .any(|w| w.request.instruments.contains(&instrument.bytes()))
    }
}
