//! Explicit samples belong to the engine, never hidden inside L2 headers.
use super::*;
use crate::clocks::Event;

impl Engine {
    pub(super) fn record_clock(&mut self, event: Event) -> Result<()> {
        self.record_clock_round(event, false)
    }
    fn record_clock_round(&mut self, event: Event, group_order_check: bool) -> Result<()> {
        let record = self.account.plan_clock(event)?;
        append(&mut self.writer, 13, &record)?;
        if !(group_order_check && record.qualified_check()) {
            commit(&mut self.writer)?;
        }
        self.account.apply_clock(&record)
    }
    pub(super) fn refresh_clock(&mut self, bind: bool) -> Result<()> {
        if self.account.clock.is_none() && !bind {
            self.time_lease = None;
            return Ok(());
        }
        let (generation, client) = self.begin_clock_refresh()?;
        let read = client.read()?;
        self.finish_clock_refresh(generation, read)
    }

    pub(super) fn begin_clock_refresh(&mut self) -> Result<(u64, pm_venue::TimeClient)> {
        self.time_lease = None;
        let origin = &self
            .account
            .opening
            .clob
            .as_ref()
            .ok_or(Error::Invalid("clock requires CLOB account"))?
            .origin;
        let client = pm_venue::TimeClient::new(origin)?;
        if self.account.clock.is_none() {
            self.record_clock(Event::Bind {
                at_ns: pm_venue::wall_time_ns()?,
                binding: client.binding().clone(),
            })?;
        }
        let generation = self
            .account
            .clock
            .as_ref()
            .and_then(|c| c.generation.checked_add(1))
            .ok_or(Error::Invalid("clock generation overflow"))?;
        self.record_clock(Event::Begin {
            at_ns: pm_venue::wall_time_ns()?,
            generation,
        })?;
        checkpoint("after-clock-begin")?;
        Ok((generation, client))
    }

    pub(super) fn finish_clock_refresh(
        &mut self,
        generation: u64,
        read: pm_venue::TimeRead,
    ) -> Result<()> {
        checkpoint("after-clock-read")?;
        self.record_clock(Event::Round {
            generation,
            observation: read.observation,
        })?;
        checkpoint("after-clock-round-commit")?;
        self.time_lease = read.lease;
        self.check_runtime_clock()?;
        Ok(())
    }
    pub(super) fn check_runtime_clock(&mut self) -> Result<()> {
        self.check_order_clock_point(false)
    }
    pub(super) fn check_order_clock_point(&mut self, _automatic: bool) -> Result<()> {
        #[cfg(all(unix, feature = "auto-strategy"))]
        let group_order_check = _automatic && self.wvm_wal.is_some();
        #[cfg(not(all(unix, feature = "auto-strategy")))]
        let group_order_check = false;
        if let Some(lease) = &self.time_lease {
            let point = lease.point()?;
            let generation = self
                .account
                .clock
                .as_ref()
                .ok_or(Error::Invalid("runtime clock without binding"))?
                .generation;
            self.record_clock_round(Event::Check { generation, point }, group_order_check)?;
        }
        Ok(())
    }
    pub(super) fn prepare_order_clock(&mut self, _automatic: bool) -> Result<()> {
        #[cfg(all(unix, feature = "auto-strategy"))]
        if _automatic && self.btc5_pilot.is_some() {
            // The pilot already refreshes the venue sample every ten seconds.
            // Qualified WVM checks join the order's durable round. A failed
            // clock qualification is independently durable before returning.
            self.check_order_clock_point(_automatic)?;
            return self.check_pilot_order_clock(_automatic);
        }
        self.refresh_clock(false)
    }
    pub(super) fn check_pilot_order_clock(&self, _automatic: bool) -> Result<()> {
        #[cfg(all(unix, feature = "auto-strategy"))]
        if _automatic && self.btc5_pilot.is_some() {
            require(
                self.time_lease.is_some() && self.account.clock_ready(),
                "BTC5 venue clock held",
            )?;
        }
        Ok(())
    }
    pub(super) fn authentication_timestamp(&self) -> Result<u64> {
        if let Some(lease) = &self.time_lease {
            if let Ok(timestamp) = lease.timestamp() {
                return Ok(timestamp);
            }
        }
        transport::timestamp()
    }
}

#[cfg(test)]
#[test]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
fn grouped_order_clock_check_commits_faults_and_replays_in_order() {
    let (dir, mut engine, _) = super::tests::private_prepared();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    for row in fixture["records"].as_array().unwrap().iter().take(3) {
        engine
            .record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
            .unwrap();
    }
    let event = |n: usize| serde_json::from_value(fixture["records"][n]["clock"].clone()).unwrap();
    engine.record_clock_round(event(3), true).unwrap();
    assert!(engine.writer.has_buffered_records() && engine.account.clock_ready());
    engine.record_clock_round(event(4), true).unwrap();
    assert!(!engine.writer.has_buffered_records() && !engine.account.clock_ready());
    let expected = engine.account.summary(false).unwrap();
    drop(engine);
    let recovered = Engine::load(&dir.0).unwrap();
    assert_eq!(recovered.account.summary(false).unwrap(), expected);
    assert!(recovered.time_lease.is_none());
}
