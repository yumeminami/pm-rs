//! Explicit public metadata acquisition, durably invalidated before each read.
use super::*;
use crate::markets::Event;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    endpoint: String,
    market_id: String,
    outcome: String,
}
impl Engine {
    #[cfg(test)]
    pub(super) fn record_market(&mut self, event: Event) -> Result<()> {
        self.record_market_for(self.account.primary.id, event)
    }
    pub(super) fn record_market_for(
        &mut self,
        instrument: pm_types::InstrumentId,
        event: Event,
    ) -> Result<()> {
        let record = self.account.plan_market_for(instrument, event)?;
        append(&mut self.writer, 13, &record)?;
        commit(&mut self.writer)?;
        self.account.apply_market(&record)
    }
    pub(super) fn check_market(&mut self, config: &Path) -> Result<()> {
        self.check_market_for(self.account.primary.id, config)
    }
    pub(super) fn check_market_for(
        &mut self,
        instrument: pm_types::InstrumentId,
        config: &Path,
    ) -> Result<()> {
        self.account.instrument(instrument)?;
        let metadata = fs::symlink_metadata(config)?;
        require(
            metadata.is_file() && metadata.len() <= 8192,
            "market source file",
        )?;
        let source: Source = serde_json::from_slice(&read_input(config)?)?;
        let binding = pm_feeds::MarketBinding::new(
            &source.endpoint,
            &source.market_id,
            &source.outcome,
            instrument.bytes(),
        )?;
        require(
            self.account.opening.version >= 4,
            "market requires authenticated account",
        )?;
        require(
            self.account
                .instrument(instrument)?
                .market
                .as_ref()
                .is_none_or(|m| m.binding == binding),
            "market source cannot be rebound",
        )?;
        self.refresh_clock(true)?;
        if self.account.instrument(instrument)?.market.is_none() {
            self.record_market_for(instrument, Event::Bind { binding })?;
        }
        self.refresh_market_for(instrument)
    }
    fn market_point(&self) -> Option<pm_venue::TimePoint> {
        self.time_lease.as_ref()?;
        self.account.clock.as_ref().map(|c| c.last_point())
    }
    pub(super) fn refresh_market_for(&mut self, instrument: pm_types::InstrumentId) -> Result<()> {
        let Some(tracking) = &self.account.instrument(instrument)?.market else {
            return Ok(());
        };
        let generation = tracking
            .generation
            .checked_add(1)
            .ok_or(Error::Invalid("market generation overflow"))?;
        let client = pm_feeds::MarketClient::new(tracking.binding.clone())?;
        let clock_generation = self
            .account
            .clock
            .as_ref()
            .ok_or(Error::Invalid("market clock missing"))?
            .generation;
        self.record_market_for(
            instrument,
            Event::Begin {
                generation,
                clock_generation,
            },
        )?;
        checkpoint("after-market-begin")?;
        let read = client.read()?;
        checkpoint("after-market-read")?;
        market_raw::persist(&self.directory, generation, &read)?;
        checkpoint("after-market-raw-commit")?;
        self.check_runtime_clock()?;
        self.record_market_for(
            instrument,
            Event::Round {
                generation,
                observation: read.observation,
                point: self.market_point(),
            },
        )?;
        checkpoint("after-market-round-commit")?;
        Ok(())
    }
    pub(super) fn check_market_order(&mut self, input: &Input) -> Result<()> {
        let instrument = self.account.input_instrument(input)?;
        let Some(market) = &self.account.instrument(instrument)?.market else {
            return Ok(());
        };
        let generation = market.generation;
        let clock_generation = self
            .account
            .clock
            .as_ref()
            .ok_or(Error::Invalid("market clock missing"))?
            .generation;
        self.record_market_for(
            instrument,
            Event::Check {
                generation,
                clock_generation,
                point: self.market_point(),
                order: Some(input.clone()),
            },
        )?;
        require(
            self.account
                .instrument(instrument)?
                .market
                .as_ref()
                .and_then(|m| m.last_order.as_ref())
                .is_some_and(|d| d.allowed),
            "market LocalPolicy rejected",
        )
    }
}
