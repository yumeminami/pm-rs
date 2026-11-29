//! Closure is proven before any order, asset or monetary projection is discarded.
use super::*;
use crate::strategy_runtime::config::Leg;

impl Account {
    pub(crate) fn retirement_tokens(&self, ids: &[u64]) -> Result<Vec<InstrumentId>> {
        let s = self
            .automation
            .as_ref()
            .ok_or(Error::Invalid("market archive strategy"))?;
        let mut tokens = Vec::new();
        for id in ids {
            let m = s.market(*id)?;
            tokens.push(m.token(Leg::Up)?);
            tokens.push(m.token(Leg::Down)?);
        }
        tokens.sort();
        require(
            tokens.windows(2).all(|p| matches!(p, [a, b] if a != b)),
            "market archive duplicate asset",
        )?;
        Ok(tokens)
    }
    pub(super) fn retirement_primary(&self, ids: &[InstrumentId]) -> Result<Option<InstrumentId>> {
        if !ids.contains(&self.primary.id) {
            return Ok(Some(self.primary.id));
        }
        let balances = self
            .primary
            .balances
            .as_ref()
            .ok_or(Error::Invalid("market archive primary balances"))?;
        let auth = self
            .primary
            .authorizations
            .as_ref()
            .ok_or(Error::Invalid("market archive primary authorization"))?;
        for (id, a) in &self.additional {
            if !ids.contains(id)
                && a.balances
                    .as_ref()
                    .is_some_and(|b| b.binding == balances.binding)
                && a.authorizations
                    .as_ref()
                    .is_some_and(|b| b.binding == auth.binding)
                && self.balance_budget_for(*id)?.is_some()
                && self.authorization_budget_for(*id)?.is_some()
            {
                return Ok(Some(*id));
            }
        }
        Ok(None)
    }
    pub(crate) fn retirement_group(&self, seed: u64) -> Result<Vec<u64>> {
        let s = self
            .automation
            .as_ref()
            .ok_or(Error::Invalid("market archive strategy"))?;
        let mut ids = BTreeSet::from([seed]);
        loop {
            let before = ids.len();
            let tokens = self.retirement_tokens(&ids.iter().copied().collect::<Vec<_>>())?;
            for r in &self.redemptions {
                if !r
                    .positions
                    .iter()
                    .any(|p| tokens.iter().any(|id| id.bytes() == p.instrument))
                {
                    continue;
                }
                for p in &r.positions {
                    let m = s
                        .config
                        .markets
                        .iter()
                        .find(|m| {
                            [Leg::Up, Leg::Down]
                                .iter()
                                .any(|leg| m.token(*leg).is_ok_and(|id| id.bytes() == p.instrument))
                        })
                        .ok_or(Error::Invalid("conversion spans unmanaged asset"))?;
                    ids.insert(m.id);
                }
            }
            if ids.len() == before {
                return Ok(ids.into_iter().collect());
            }
        }
    }
    pub(crate) fn market_retirement_candidate(&self) -> Option<Vec<u64>> {
        let history = self.history.as_ref()?;
        if !history.markets.enabled {
            return None;
        }
        let cycle = self.automation.as_ref()?.cycle.as_ref()?;
        for id in cycle.markets.keys() {
            if let Ok(ids) = self.retirement_group(*id) {
                if self.check_market_retirement(&ids, false).is_ok() {
                    return Some(ids);
                }
            }
        }
        None
    }
    pub(super) fn check_market_retirement(&self, ids: &[u64], drained: bool) -> Result<()> {
        let history = self
            .history
            .as_ref()
            .ok_or(Error::Invalid("market archive history"))?;
        let s = self
            .automation
            .as_ref()
            .ok_or(Error::Invalid("market archive strategy"))?;
        let cycle = s
            .cycle
            .as_ref()
            .ok_or(Error::Invalid("market archive cycle"))?;
        require(
            history.markets.enabled
                && !ids.is_empty()
                && ids.len() < s.config.markets.len()
                && ids.windows(2).all(|pair| matches!(pair, [a, b] if a < b))
                && !cycle.halted
                && !self.alarm
                && !self.financial_pending()
                && self.historical_instrument.is_none(),
            "market archive financial work or capacity",
        )?;
        let tokens = self.retirement_tokens(ids)?;
        require(
            self.retirement_primary(&tokens)?.is_some(),
            "market archive needs qualified replacement",
        )?;
        require(
            self.automation_open_cost(&tokens)? == 0,
            "market archive unreleased strategy cost",
        )?;
        require(
            s.sources.as_ref().is_none_or(|source| {
                source
                    .books
                    .iter()
                    .all(|b| !ids.contains(&b.binding.market))
                    && source
                        .bindings
                        .books
                        .iter()
                        .all(|b| !ids.contains(&b.market))
            }),
            "market archive has reader binding",
        )?;
        for id in ids {
            let tracked = cycle
                .markets
                .get(id)
                .ok_or(Error::Invalid("market archive metadata"))?;
            let resolution = tracked
                .resolution
                .as_ref()
                .ok_or(Error::Invalid("market archive unresolved"))?;
            let ready_ms = (resolution.at_ns / 1_000_000)
                .checked_add(cycle.policy.settlement_delay_ms)
                .ok_or(Error::Invalid("market archive time"))?;
            require(
                tracked.closed_seen && tracked.fault.is_none() && s.now >= ready_ms,
                "market archive resolution held",
            )?;
            if let Some(work) = self.redemption_work.get(id) {
                require(
                    self.redemption_complete(work),
                    "market archive unfinished conversion",
                )?;
            }
            for leg in [Leg::Up, Leg::Down] {
                let token = s.market(*id)?.token(leg)?;
                let ledger = self.execution.book().ledger(token)?;
                require(
                    ledger.settled_shares().micros() == 0
                        && ledger.inventory()?.micros() == 0
                        && ledger.available_shares()?.micros() == 0,
                    "market archive nonempty inventory",
                )?;
                let tracking = self
                    .instrument(token)?
                    .balances
                    .as_ref()
                    .ok_or(Error::Invalid("market archive balance binding"))?;
                let sample = tracking
                    .state
                    .snapshot()
                    .last
                    .ok_or(Error::Invalid("market archive missing balance"))?;
                let block = pm_venue::BalanceBlock {
                    height: sample.height,
                    hash: sample.hash,
                    timestamp: sample.block_time,
                };
                require(
                    self.redemption_balances.contains(&token)
                        && tracking.rpc_fault.is_none()
                        && tracking.state.gate() == pm_reconcile::Gate::Open
                        && sample.balances.shares == 0
                        && sample.height >= resolution.block
                        && sample.block_time >= resolution.at_ns / 1_000_000_000
                        && sample.observed_at.checked_mul(1000).is_some_and(|ms| {
                            ms >= ready_ms && s.now.checked_sub(ms).is_some_and(|age| age <= 30_000)
                        })
                        && self.balance_at_for(token, block)? == Some(sample.balances),
                    "market archive needs fresh post-resolution balance",
                )?;
                let scope = history
                    .scopes
                    .get(&token)
                    .ok_or(Error::Invalid("market archive missing scan"))?;
                require(
                    scope.completed == Some(scope.generation)
                        && scope.cursor.is_none()
                        && scope.error.is_none()
                        && scope
                            .completed_at
                            .and_then(|at| at.checked_mul(1000))
                            .is_some_and(|ms| {
                                ms >= ready_ms
                                    && s.now.checked_sub(ms).is_some_and(|age| age <= 30_000)
                            }),
                    "market archive needs post-resolution full scan",
                )?;
                if self.execution.book().converted(token) {
                    require(
                        s.cost_releases
                            .iter()
                            .any(|r| r.instrument == token.bytes())
                            && self
                                .redemptions
                                .iter()
                                .any(|r| r.positions.iter().any(|p| p.instrument == token.bytes())),
                        "market archive conversion provenance",
                    )?;
                }
            }
        }
        for order in self
            .execution
            .orders()
            .values()
            .filter(|o| tokens.contains(&o.intent.instrument()))
        {
            require(
                !drained
                    && order.terminal()
                    && !order.pending()
                    && order.reservation.is_none()
                    && match order.hold()? {
                        pm_risk::Hold::Cash(n) => n.micros() == 0,
                        pm_risk::Hold::Shares(n) => n.is_none(),
                    },
                "market archive unfinished orders",
            )?;
        }
        let height = self
            .execution_retirement_height()?
            .ok_or(Error::Invalid("market archive missing balance cut"))?;
        for (key, row) in self
            .execution
            .book()
            .trades()
            .filter(|(_, r)| tokens.contains(&r.instrument()))
        {
            require(
                !drained
                    && row.trade().state() == Some(pm_ledger::Settlement::Final)
                    && self
                        .receipt_anchors
                        .get(key)
                        .is_some_and(|a| a.height <= height),
                "market archive unretired execution",
            )?;
        }
        for r in self.redemptions.iter().filter(|r| {
            r.positions
                .iter()
                .any(|p| tokens.iter().any(|t| t.bytes() == p.instrument))
        }) {
            require(
                r.positions
                    .iter()
                    .all(|p| tokens.iter().any(|t| t.bytes() == p.instrument)),
                "market archive split conversion",
            )?;
            for token in self.instrument_ids() {
                let sample = self
                    .instrument(token)?
                    .balances
                    .as_ref()
                    .and_then(|b| b.state.snapshot().last)
                    .ok_or(Error::Invalid("market archive missing shared balance"))?;
                require(
                    sample.height > r.block_number
                        || (sample.height == r.block_number && sample.hash == r.block_hash),
                    "market archive conversion crosses retained balance",
                )?;
            }
        }
        Ok(())
    }
}
