//! Commit historical changes only at the serial owner's quiet boundary.
//! Preview identity, scope and holds before logging; cache failure stops service.
use super::*;
use crate::history::{Event, Record};
impl Engine {
    pub(super) fn scan_history(
        &mut self,
        token: pm_types::InstrumentId,
        client: &pm_venue::ClobClient,
    ) -> Result<()> {
        self.record_history(Event::Begin {
            token: token.bytes(),
        })?;
        let generation = self
            .account
            .history
            .as_ref()
            .and_then(|h| h.scopes.get(&token))
            .ok_or(Error::Invalid("history scan scope"))?
            .scan_generation;
        let mut cursor = "MA==".to_owned();
        let mut visited = std::collections::BTreeSet::new();
        let condition = self.account.btc5_trade_condition(token);
        for _ in 0..16 {
            if !visited.insert(cursor.clone()) {
                break;
            }
            let started = std::time::Instant::now();
            let result = crate::read_worker::read_asset_page(
                client,
                self.account.identity.maker,
                token,
                condition,
                &cursor,
                self.authentication_timestamp()?,
            );
            let page = match result {
                Ok(page) => page,
                Err(error) => {
                    self.record_history(Event::Fault {
                        token: token.bytes(),
                        generation,
                        message: "trade-page-unavailable".into(),
                    })?;
                    return Err(error.into());
                }
            };
            let next = page.next_cursor.clone();
            self.record_history(Event::Page {
                generation,
                page: Box::new(page),
            })?;
            checkpoint("after-discovery-page-commit")?;
            if started.elapsed() > std::time::Duration::from_secs(3) {
                self.record_history(Event::Fault {
                    token: token.bytes(),
                    generation,
                    message: "trade-page-expired-during-commit".into(),
                })?;
                return Err(Error::Invalid("historical scan deadline"));
            }
            if self.account.alarm {
                return Err(Error::Invalid("discovery conflict; placements held"));
            }
            match next {
                Some(next) => cursor = next,
                None => return Ok(()),
            }
        }
        self.record_history(Event::Fault {
            token: token.bytes(),
            generation,
            message: "trade-scan-cycle-or-page-bound".into(),
        })?;
        Err(Error::Invalid("historical scan cycle or page bound"))
    }
    pub(super) fn record_history(&mut self, event: Event) -> Result<()> {
        let record = Record {
            history_version: event.version(),
            event,
        };
        require(
            payload(&record)?.len() <= 950_000,
            "historical record bound",
        )?;
        let next = self.history.plan(&self.account, &record)?;
        append(&mut self.writer, 13, &record)?;
        checkpoint("before-history-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-history-commit")?;
        self.history.commit(&mut self.account, next)
    }
    pub(super) fn enable_history(&mut self) -> Result<()> {
        if self.account.history.is_none() {
            self.record_history(Event::Enable)?;
        }
        Ok(())
    }
    pub(super) fn enable_market_history(&mut self) -> Result<()> {
        self.enable_history()?;
        if self
            .account
            .history
            .as_ref()
            .is_some_and(|h| !h.markets.enabled)
        {
            self.record_history(Event::EnableMarkets)?;
        }
        Ok(())
    }
    pub(super) fn retire_history(&mut self) -> Result<()> {
        self.history.check()?;
        if let Some(history) = &self.account.history {
            require(
                history.retired == self.account.execution.historical_orders(),
                "history order count differs",
            )?;
        }
        if self.account.history.is_none() {
            return Ok(());
        }
        self.retire_execution_history()?;
        self.retire_market_history()?;
        if self.account.execution.orders().len() < 256 {
            return Ok(());
        }
        let ids: Vec<_> = self
            .account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| o.terminal() && !o.pending() && o.reservation.is_none())
            .take(32)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let event = self.history.retire_event(&self.account, id)?;
            self.record_history(event)?;
        }
        Ok(())
    }
    pub(super) fn retire_market_history(&mut self) -> Result<()> {
        let Some(markets) = self.account.market_retirement_candidate() else {
            return Ok(());
        };
        let tokens = self.account.retirement_tokens(&markets)?;
        // Fixed work per quiet boundary. A group can drain over several turns;
        // every removal has its own durable identity before registry retirement.
        let orders: Vec<_> = self
            .account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| tokens.contains(&o.intent.instrument()))
            .take(32)
            .map(|(id, _)| *id)
            .collect();
        for id in orders {
            self.record_history(self.history.retire_event(&self.account, id)?)?;
        }
        if self
            .account
            .execution
            .orders()
            .values()
            .any(|o| tokens.contains(&o.intent.instrument()))
        {
            return Ok(());
        }
        let keys: Vec<_> = self
            .account
            .execution
            .book()
            .trades()
            .filter(|(_, r)| tokens.contains(&r.instrument()))
            .take(32)
            .map(|(key, _)| *key)
            .collect();
        for key in keys {
            self.record_history(self.history.retire_execution_event(&self.account, key)?)?;
        }
        if self
            .account
            .execution
            .book()
            .trades()
            .any(|(_, r)| tokens.contains(&r.instrument()))
        {
            return Ok(());
        }
        self.record_history(self.history.retire_markets_event(&self.account, &markets)?)
    }
    fn retire_execution_history(&mut self) -> Result<()> {
        if self.account.execution.book().len() < 2048 {
            return Ok(());
        }
        let Some(height) = self.account.execution_retirement_height()? else {
            return Ok(());
        };
        let keys: Vec<_> = self
            .account
            .execution
            .book()
            .trades()
            .filter(|(key, row)| {
                row.trade().state() == Some(pm_ledger::Settlement::Final)
                    && self
                        .account
                        .receipt_anchors
                        .get(key)
                        .is_some_and(|a| a.height <= height)
            })
            .take(32)
            .map(|(key, _)| *key)
            .collect();
        for key in keys {
            let event = self.history.retire_execution_event(&self.account, key)?;
            self.record_history(event)?;
        }
        Ok(())
    }
}
