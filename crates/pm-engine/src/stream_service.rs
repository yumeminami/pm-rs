//! The owner commits one bounded public input at a time; reader freshness is ephemeral.
use super::*;
use crate::book_feed::Input as FeedInput;
use pm_feeds::{MarketStream, StreamConfig, StreamEvent};
use std::time::{Duration, Instant};
#[cfg(test)]
#[path = "book_replay_tests.rs"]
mod tests;

pub(super) struct Feed {
    reader: MarketStream,
    session: u64,
    last_book: Option<Instant>,
}
impl Engine {
    fn record_book_feed(&mut self, input: FeedInput) -> Result<()> {
        let record = self.account.plan_book_feed(input)?;
        require(payload(&record)?.len() <= 950_000, "book feed record bound")?;
        append(&mut self.writer, 13, &record)?;
        commit(&mut self.writer)?;
        checkpoint("after-book-feed-commit")?;
        if matches!(
            &record.book_feed,
            FeedInput::Stream {
                input: StreamEvent::Frame { .. },
                ..
            }
        ) {
            checkpoint("after-book-frame-commit")?;
        }
        self.account.apply_book_feed(&record)
    }
}
impl Feed {
    pub(super) fn new(engine: &mut Engine, config: StreamConfig) -> Result<Self> {
        let instrument = pm_types::InstrumentId::from_decimal_str(&engine.account.opening.token)?;
        let binding = config.binding(instrument)?;
        let session = engine
            .account
            .runtime
            .as_ref()
            .ok_or(Error::Invalid("book stream runtime"))?
            .session;
        engine.record_book_feed(FeedInput::Session { session, binding })?;
        Ok(Self {
            reader: MarketStream::start(&config, instrument)?,
            session,
            last_book: None,
        })
    }
    pub(super) fn advance(&mut self, engine: &mut Engine) -> Result<bool> {
        let Some(delivery) = self.reader.take()? else {
            return Ok(false);
        };
        let frame = match &delivery.event {
            StreamEvent::Frame { sequence, .. } => Some(*sequence),
            _ => None,
        };
        let generation = delivery.event.generation();
        engine.record_book_feed(FeedInput::Stream {
            session: self.session,
            input: delivery.event,
        })?;
        let book = &engine
            .account
            .primary
            .book_feed
            .as_ref()
            .ok_or(Error::Invalid("book stream state"))?
            .book;
        let view = book.summary()?;
        if frame.is_some_and(|seq| seq == view.book_sequence) {
            self.last_book = Some(delivery.received);
        }
        if !book.ready() {
            self.last_book = None;
            if frame.is_some() && view.fault.as_deref() != Some("snapshot-required") {
                self.reader.resnapshot(generation)?;
            }
        }
        Ok(true)
    }
    pub(super) fn view(&self, account: &Account) -> Result<serde_json::Value> {
        let connection = self.reader.status()?;
        let age = self.last_book.map(|t| t.elapsed());
        let live = account
            .primary
            .book_feed
            .as_ref()
            .is_some_and(|b| b.book.ready() && b.book.generation() == connection.generation)
            && connection.online
            && age.is_some_and(|a| a <= Duration::from_secs(2));
        Ok(
            serde_json::json!({"enabled":true,"live":live,"connection":connection,"book_age_ms":age.map(|t|t.as_millis()),"strategy_driven":false}),
        )
    }
}
