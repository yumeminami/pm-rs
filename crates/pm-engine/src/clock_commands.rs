//! Explicit samples belong to the engine, never hidden inside L2 headers.
use super::*;
use crate::clocks::Event;

impl Engine {
    pub(super) fn record_clock(&mut self, event: Event) -> Result<()> {
        let record = self.account.plan_clock(event)?;
        append(&mut self.writer, 13, &record)?;
        commit(&mut self.writer)?;
        self.account.apply_clock(&record)
    }
    pub(super) fn refresh_clock(&mut self, bind: bool) -> Result<()> {
        self.time_lease = None;
        if self.account.clock.is_none() && !bind {
            return Ok(());
        }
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
        let read = client.read()?;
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
        if let Some(lease) = &self.time_lease {
            let point = lease.point()?;
            let generation = self
                .account
                .clock
                .as_ref()
                .ok_or(Error::Invalid("runtime clock without binding"))?
                .generation;
            self.record_clock(Event::Check { generation, point })?;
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
