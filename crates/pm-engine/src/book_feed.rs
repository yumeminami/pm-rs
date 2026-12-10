//! Public book input/decision pairs replay without constructing a reader.
//! A recorded snapshot remains historical; current-process freshness is separate.
use crate::{model::Account, require, Error, Result};
use pm_feeds::{BookBinding, BookSummary, BookTracker, StreamEvent};
use pm_types::InstrumentId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub enum Input {
    Session { session: u64, binding: BookBinding },
    Stream { session: u64, input: StreamEvent },
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub session: u64,
    pub book: BookSummary,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<[u8; 32]>,
    pub book_feed: Input,
    pub decision: View,
}
#[derive(Clone)]
#[cfg_attr(
    feature = "auto-strategy",
    derive(serde::Deserialize, serde::Serialize)
)]
pub struct Tracking {
    pub session: u64,
    pub book: BookTracker,
}
impl Tracking {
    pub fn view(&self) -> Result<View> {
        Ok(View {
            session: self.session,
            book: self.book.summary()?,
        })
    }
}
impl Account {
    pub fn plan_book_feed(&self, event: Input) -> Result<Record> {
        self.plan_book_feed_for(self.primary.id, event)
    }
    fn next_book_feed(&self, instrument: InstrumentId, input: &Input) -> Result<Tracking> {
        let runtime = self
            .runtime
            .as_ref()
            .ok_or(Error::Invalid("book feed without runtime"))?;
        let session = match input {
            Input::Session { session, .. } | Input::Stream { session, .. } => *session,
        };
        require(
            session == runtime.session
                && runtime.action != crate::runtime_control::Action::Shutdown,
            "book feed runtime session",
        )?;
        match input {
            Input::Session { binding, .. } => {
                require(
                    binding.instrument == instrument.bytes(),
                    "book feed account instrument",
                )?;
                if let Some(old) = &self.instrument(instrument)?.book_feed {
                    require(
                        old.session < session && old.book.binding == *binding,
                        "book feed source/session changed",
                    )?;
                }
                Ok(Tracking {
                    session,
                    book: BookTracker::new(binding.clone())?,
                })
            }
            Input::Stream { input, .. } => {
                let mut next = self
                    .instrument(instrument)?
                    .book_feed
                    .clone()
                    .ok_or(Error::Invalid("book feed input without binding"))?;
                require(next.session == session, "book feed input session")?;
                next.book.apply(input)?;
                Ok(next)
            }
        }
    }
    pub fn plan_book_feed_for(&self, instrument: InstrumentId, book_feed: Input) -> Result<Record> {
        let decision = self.next_book_feed(instrument, &book_feed)?.view()?;
        Ok(Record {
            instrument: self.scope(instrument)?,
            book_feed,
            decision,
        })
    }
    pub fn apply_book_feed(&mut self, record: &Record) -> Result<()> {
        let instrument = self.scoped_instrument(record.instrument)?;
        let next = self.next_book_feed(instrument, &record.book_feed)?;
        require(
            next.view()? == record.decision,
            "book feed decision mismatch",
        )?;
        self.instrument_mut(instrument)?.book_feed = Some(next);
        Ok(())
    }
}
