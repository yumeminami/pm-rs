//! Share exact trade queries while retaining independent order scan authority.
//! Partial durable batches replay as ordinary pages; coverage is process-local.
//! See docs/AUTHENTICATED_DISCOVERY_BATCHES.md for bounds and crash behavior.
use super::*;
use std::ops::Bound::{Excluded, Unbounded};

fn cursor(order: &crate::model::Order) -> &str {
    order.discovery.cursor.as_deref().unwrap_or("MA==")
}

impl Maintenance {
    pub(super) fn page_job(&mut self, engine: &mut Engine, now: Instant) -> Result<Option<Job>> {
        #[cfg(feature = "auto-strategy")]
        if engine.account.history.is_some() {
            return self.asset_page_job(engine, now);
        }
        for (id, _) in engine
            .account
            .execution
            .orders()
            .iter()
            .filter(|(_, o)| !o.unsigned)
        {
            self.scans.entry(*id).or_insert(Scan {
                due: now,
                completed: None,
                from_head: false,
                visited: BTreeSet::new(),
            });
        }
        let ready = || {
            self.scans
                .range((Excluded(self.last_page), Unbounded))
                .chain(self.scans.range(..=self.last_page))
                .filter(|(_, scan)| scan.due <= now)
        };
        let Some((&first, _)) = ready().next() else {
            return Ok(None);
        };
        let order = engine
            .account
            .execution
            .orders()
            .get(&first)
            .ok_or(Error::Invalid("maintenance discovery order"))?;
        let token = order.intent.instrument();
        let cursor = cursor(order).to_owned();
        let ids: Vec<_> = ready()
            .filter_map(|(&id, _)| {
                engine
                    .account
                    .execution
                    .orders()
                    .get(&id)
                    .filter(|o| {
                        !o.unsigned && o.intent.instrument() == token && self::cursor(o) == cursor
                    })
                    .map(|_| id)
            })
            .take(pm_venue::TRADE_PAGE_BATCH_LIMIT)
            .collect();
        // Advance by the fair seed, not the largest batched ID: interleaved
        // assets/cursors must still receive their turn on the single worker.
        self.last_page = first;
        let timestamp = engine.authentication_timestamp()?;
        let mut orders = Vec::with_capacity(ids.len());
        for id in ids {
            if self.begin_page(engine, id, &cursor, now)? {
                let order = engine
                    .account
                    .execution
                    .orders()
                    .get(&id)
                    .ok_or(Error::Invalid("maintenance discovery order"))?;
                orders.push(PageOrder {
                    id,
                    hash: order.hash,
                    side: order.intent.side(),
                });
            }
        }
        Ok((!orders.is_empty()).then_some(Job::Page {
            orders,
            wallet: engine.account.identity.maker,
            token,
            cursor,
            timestamp,
        }))
    }

    fn begin_page(
        &mut self,
        engine: &mut Engine,
        id: u64,
        cursor: &str,
        now: Instant,
    ) -> Result<bool> {
        let order = engine
            .account
            .execution
            .orders()
            .get(&id)
            .ok_or(Error::Invalid("maintenance discovery order"))?;
        if !order.discovery.started || order.discovery.cursor.is_none() {
            engine.record_discovery(DiscoveryRecord::Start { id })?;
        }
        let scan = self
            .scans
            .get_mut(&id)
            .ok_or(Error::Invalid("maintenance scan"))?;
        if scan.visited.is_empty() {
            scan.from_head = cursor == "MA==";
        }
        if scan.visited.len() >= 16 || !scan.visited.insert(cursor.to_owned()) {
            scan.visited.clear();
            scan.completed = None;
            scan.from_head = false;
            scan.due = after(now, self.config.discovery_ms)?;
            self.fault(engine, id, "trade-scan-cycle-or-page-bound")?;
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) fn complete_pages(
        &mut self,
        engine: &mut Engine,
        job: &Job,
        result: Result<Vec<pm_venue::DiscoveryPage>>,
        started: Instant,
    ) -> Result<()> {
        let Job::Page { orders, .. } = job else {
            return Err(Error::Invalid("maintenance page job"));
        };
        let pages = match result {
            Ok(pages) => {
                Self::validate_pages(engine, job, &pages)?;
                Some(pages)
            }
            Err(_) => None,
        };
        let mut pages = pages.map(Vec::into_iter);
        for order in orders {
            let page = pages.as_mut().and_then(Iterator::next);
            self.complete_page(engine, order.id, page, started)?;
        }
        Ok(())
    }

    fn validate_pages(engine: &Engine, job: &Job, pages: &[pm_venue::DiscoveryPage]) -> Result<()> {
        let Job::Page {
            orders,
            wallet,
            token,
            cursor,
            timestamp,
        } = job
        else {
            return Err(Error::Invalid("maintenance page job"));
        };
        require(
            !orders.is_empty()
                && orders.len() <= pm_venue::TRADE_PAGE_BATCH_LIMIT
                && orders.len() == pages.len(),
            "maintenance page membership",
        )?;
        let binding = engine
            .account
            .opening
            .clob
            .as_ref()
            .ok_or(Error::Invalid("maintenance CLOB"))?;
        let provider = binding.provider()?;
        let first = pages
            .first()
            .ok_or(Error::Invalid("maintenance empty pages"))?;
        let mut ids = BTreeSet::new();
        for (order, page) in orders.iter().zip(pages) {
            page.validate()?;
            require(
                ids.insert(order.id)
                    && page.provider == provider
                    && page.owner_sha256 == binding.owner_sha256
                    && page.order_hash == order.hash
                    && page.wallet == *wallet
                    && page.instrument == token.bytes()
                    && page.buy == (order.side == pm_types::Side::Buy)
                    && page.timestamp == *timestamp
                    && page.cursor == *cursor
                    && page.next_cursor == first.next_cursor
                    && page.response_sha256 == first.response_sha256
                    && page.response_len == first.response_len
                    && engine
                        .account
                        .execution
                        .orders()
                        .get(&order.id)
                        .is_some_and(|o| {
                            !o.unsigned
                                && o.hash == order.hash
                                && o.intent.instrument() == *token
                                && o.intent.side() == order.side
                                && o.discovery.cursor.as_deref() == Some(cursor)
                        })
                    && *wallet == engine.account.identity.maker,
                "maintenance page scope",
            )?;
        }
        Ok(())
    }

    fn complete_page(
        &mut self,
        engine: &mut Engine,
        id: u64,
        page: Option<pm_venue::DiscoveryPage>,
        started: Instant,
    ) -> Result<()> {
        let accepted = match page {
            Some(page) if started.elapsed() <= Duration::from_secs(3) => {
                engine.record_discovery(DiscoveryRecord::Page {
                    id,
                    page: Box::new(page),
                })?;
                checkpoint("after-discovery-page-commit")?;
                if started.elapsed() > Duration::from_secs(3) {
                    self.fault(engine, id, "trade-page-unavailable")?;
                    false
                } else {
                    engine
                        .account
                        .execution
                        .orders()
                        .get(&id)
                        .is_some_and(|o| o.discovery.error.is_none())
                }
            }
            _ => {
                self.fault(engine, id, "trade-page-unavailable")?;
                false
            }
        };
        let now = Instant::now();
        let end = engine
            .account
            .execution
            .orders()
            .get(&id)
            .is_some_and(|o| o.discovery.cursor.is_none());
        let scan = self
            .scans
            .get_mut(&id)
            .ok_or(Error::Invalid("maintenance scan result"))?;
        if accepted && end {
            // Neither an inherited tail nor owner-side processing refreshes age.
            scan.completed = scan.from_head.then_some(started);
        }
        if !accepted {
            scan.completed = None;
        }
        if !accepted || end {
            scan.visited.clear();
            scan.due = if accepted && end && !scan.from_head {
                now
            } else {
                after(now, self.config.discovery_ms)?
            };
            scan.from_head = false;
        } else {
            scan.due = now;
        }
        Ok(())
    }
}
