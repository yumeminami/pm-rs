//! Resolved loser tokens can remain in custody after a binary market settles.
use crate::{
    model::Account,
    strategy_runtime::config::{Leg, Market},
    Result,
};
use pm_oms::strategy::Position;
use pm_types::InstrumentId;

impl Account {
    /// This projection has no ledger side effects. Both planning paths use it.
    pub(super) fn wvm_risk_position(
        &self,
        market: &Market,
        mut position: Position,
    ) -> Result<Position> {
        if self
            .automation_state()?
            .cycle
            .as_ref()
            .and_then(|c| c.policy.wvm_btc5.as_ref())
            .is_some_and(|p| p.paper_aligned())
            && self.wvm_zero_payout_cut(market)?.is_some()
        {
            position.up_micros = 0;
            position.down_micros = 0;
            position.cost_micros = 0;
        }
        Ok(position)
    }

    /// All payments due to remaining inventory must be zero, including the opposite leg.
    fn wvm_zero_payout_cut(&self, market: &Market) -> Result<Option<u64>> {
        let Some(cycle) = self
            .automation_state()?
            .cycle
            .as_ref()
            .filter(|c| !c.halted && c.policy.wvm_btc5.is_some())
        else {
            return Ok(None);
        };
        let Some(tracked) = cycle.markets.get(&market.id) else {
            return Ok(None);
        };
        let Some(resolution) = tracked.resolution.as_ref() else {
            return Ok(None);
        };
        if resolution.condition != tracked.metadata.condition
            || !tracked.closed_seen
            || !matches!(resolution.payouts_micros, [0, 1_000_000] | [1_000_000, 0])
            || self.execution.historical_pending()
        {
            return Ok(None);
        }
        let tokens = [market.token(Leg::Up)?, market.token(Leg::Down)?];
        let mut loser_held = false;
        for (index, raw) in tracked.metadata.instruments.iter().enumerate() {
            let token = InstrumentId::new(*raw)?;
            if !tokens.contains(&token) {
                return Ok(None);
            }
            let ledger = self.execution.book().ledger(token)?;
            let shares = ledger.settled_shares().micros();
            if shares < 0
                || ledger.inventory()?.micros() != shares
                || (shares > 0 && resolution.payouts_micros[index] != 0)
            {
                return Ok(None);
            }
            loser_held |= shares > 0;
        }
        if !loser_held {
            return Ok(None);
        }
        for order in self
            .execution
            .orders()
            .values()
            .filter(|o| tokens.contains(&o.intent.instrument()))
        {
            if !order.terminal() || order.pending() || super::runtime::cash(order)? != 0 {
                return Ok(None);
            }
        }
        Ok(Some(resolution.block))
    }

    /// Audit reports the economic risk independently of the guard enrolled in the old WAL.
    pub(crate) fn wvm_custody_report(&self) -> Result<serde_json::Value> {
        let state = self.automation_state()?;
        crate::require(state.config.wvm_btc5(), "WVM custody requires WVM account")?;
        let mut markets = Vec::new();
        for market in &state.config.markets {
            let up = self
                .execution
                .book()
                .ledger(market.token(Leg::Up)?)?
                .settled_shares()
                .micros();
            let down = self
                .execution
                .book()
                .ledger(market.token(Leg::Down)?)?
                .settled_shares()
                .micros();
            let cut = self.wvm_zero_payout_cut(market)?;
            markets.push(serde_json::json!({"start_s":market.start_s, "up_micros":up,
                "down_micros":down, "zero_payout_block":cut}));
        }
        Ok(
            serde_json::json!({"cash_micros":self.execution.book().settled_cash().micros(),
            "account_alarm":self.alarm, "financial_pending": self.financial_pending(), "markets":markets}),
        )
    }

    #[cfg(unix)]
    pub(crate) fn wvm_custody_cut(&self, token: InstrumentId) -> Result<Option<u64>> {
        for market in &self.automation_state()?.config.markets {
            if market.token(Leg::Up)? == token || market.token(Leg::Down)? == token {
                return self.wvm_zero_payout_cut(market);
            }
        }
        Ok(None)
    }
}
