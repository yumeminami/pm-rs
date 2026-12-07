//! Asset-scoped scans continue after terminal contexts leave the resident map.
//! Only a fresh full head pass covering the current signing generation qualifies.
use super::*;
use crate::history::Event;
#[cfg(test)]
#[path = "maintenance_history_tests.rs"]
mod tests;
pub(super) struct AssetScan {
    due: Instant,
    visited: BTreeSet<String>,
    completed: Option<(u64, Instant)>,
    condition: Option<[u8; 32]>,
}
impl Maintenance {
    pub(super) fn assets_fresh(&self, account: &Account) -> bool {
        let Some(history) = &account.history else {
            return false;
        };
        account.instrument_ids().all(|id| {
            history.scopes.get(&id).is_some_and(|scope| {
                scope.cursor.is_none()
                    && scope.error.is_none()
                    && self
                        .asset_scans
                        .get(&id)
                        .and_then(|s| s.completed)
                        .is_some_and(|(generation, at)| {
                            generation == scope.generation
                                && at.elapsed() <= Duration::from_secs(30)
                        })
            })
        })
    }
    pub(super) fn asset_page_job(
        &mut self,
        engine: &mut Engine,
        now: Instant,
    ) -> Result<Option<Job>> {
        for token in engine.account.instrument_ids() {
            self.asset_scans.entry(token).or_insert(AssetScan {
                due: now,
                visited: BTreeSet::new(),
                completed: None,
                condition: None,
            });
        }
        let due = self
            .asset_scans
            .iter()
            .map(|(id, s)| {
                let new_order = engine
                    .account
                    .history
                    .as_ref()
                    .and_then(|history| history.scopes.get(id))
                    .is_some_and(|scope| {
                        scope.error.is_none()
                            && scope.cursor.is_none()
                            && scope.completed != Some(scope.generation)
                    });
                (*id, if new_order { now } else { s.due })
            })
            .collect();
        let Some(token) = next_due(&due, self.last_asset, now, None) else {
            return Ok(None);
        };
        self.last_asset = Some(token);
        if self
            .asset_scans
            .get(&token)
            .is_some_and(|s| s.visited.is_empty())
        {
            engine.record_history(Event::Begin {
                token: token.bytes(),
            })?;
        }
        let scope = engine
            .account
            .history
            .as_ref()
            .and_then(|h| h.scopes.get(&token))
            .ok_or(Error::Invalid("historical scan scope"))?;
        let cursor = scope
            .cursor
            .clone()
            .ok_or(Error::Invalid("historical scan cursor"))?;
        let generation = scope.scan_generation;
        let scan = self
            .asset_scans
            .get_mut(&token)
            .ok_or(Error::Invalid("historical scheduler scope"))?;
        if scan.visited.is_empty() {
            scan.condition = engine.account.btc5_trade_condition(token);
        }
        if scan.visited.len() >= 16 || !scan.visited.insert(cursor.clone()) {
            self.asset_fault(
                engine,
                token,
                generation,
                "trade-scan-cycle-or-page-bound",
                now,
            )?;
            return Ok(None);
        }
        Ok(Some(Job::AssetPage {
            wallet: engine.account.identity.maker,
            token,
            condition: scan.condition,
            cursor,
            timestamp: engine.authentication_timestamp()?,
            generation,
        }))
    }
    fn asset_fault(
        &mut self,
        engine: &mut Engine,
        token: InstrumentId,
        generation: u64,
        message: &'static str,
        now: Instant,
    ) -> Result<()> {
        engine.record_history(Event::Fault {
            token: token.bytes(),
            generation,
            message: message.into(),
        })?;
        let scan = self
            .asset_scans
            .get_mut(&token)
            .ok_or(Error::Invalid("historical scheduler fault"))?;
        scan.completed = None;
        scan.visited.clear();
        scan.due = after(now, self.config.discovery_ms)?;
        self.fault = Some(message);
        Ok(())
    }
    pub(super) fn complete_asset(
        &mut self,
        engine: &mut Engine,
        job: Job,
        result: Result<pm_venue::AssetPage>,
        started: Instant,
    ) -> Result<()> {
        let Job::AssetPage {
            wallet,
            token,
            cursor,
            timestamp,
            generation,
            ..
        } = job
        else {
            return Err(Error::Invalid("historical job kind"));
        };
        let page = match result {
            Ok(page) if started.elapsed() <= Duration::from_secs(3) => page,
            _ => {
                return self.asset_fault(
                    engine,
                    token,
                    generation,
                    "trade-page-unavailable",
                    Instant::now(),
                )
            }
        };
        require(
            page.wallet == wallet
                && page.instrument == token.bytes()
                && page.cursor == cursor
                && page.timestamp == timestamp,
            "historical result request binding",
        )?;
        let complete = page.next_cursor.is_none();
        engine.record_history(Event::Page {
            generation,
            page: Box::new(page),
        })?;
        let now = Instant::now();
        if started.elapsed() > Duration::from_secs(3) {
            return self.asset_fault(
                engine,
                token,
                generation,
                "trade-page-expired-during-commit",
                now,
            );
        }
        let scan = self
            .asset_scans
            .get_mut(&token)
            .ok_or(Error::Invalid("historical result scope"))?;
        if complete {
            scan.completed = Some((generation, started));
            scan.visited.clear();
            scan.due = after(now, self.config.discovery_ms)?;
        } else {
            scan.due = now;
        }
        Ok(())
    }
}
