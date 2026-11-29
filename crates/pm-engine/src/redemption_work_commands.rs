//! Only the journal owner publishes requests/results; RPC jobs carry data only.
use super::*;
use crate::redemption_work::{Event, Record, Submission};

impl Engine {
    pub(super) fn record_redemption_work(&mut self, event: Event) -> Result<()> {
        let record = Record {
            redemption_work_version: 1,
            event,
        };
        self.account.validate_redemption_work(&record)?;
        if let Event::Result { key, .. } = &record.event {
            if self.account.redemption_work(*key)?.submitted.is_some() {
                return Ok(());
            }
        }
        append(&mut self.writer, 13, &record)?;
        checkpoint("before-redemption-work-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-redemption-work-commit")?;
        self.account.apply_redemption_work(&record)
    }
    pub(super) fn request_redemption(&mut self, at: u64) -> Result<bool> {
        let Some(cycle) = self
            .account
            .automation
            .as_ref()
            .and_then(|s| s.cycle.as_ref())
        else {
            return Ok(false);
        };
        // Readiness failures are ordinary pending work. Journal failures below
        // are fatal and cannot be converted into a successful retry.
        let request = cycle
            .markets
            .keys()
            .filter(|id| !self.account.redemption_work.contains_key(id))
            .find_map(|id| self.account.redemption_request(*id, at).ok());
        if let Some(request) = request {
            self.record_redemption_work(Event::Request { request })?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub(super) fn redemption_result(
        &mut self,
        key: [u8; 32],
        transaction: [u8; 32],
        uid: u32,
        approval: &str,
    ) -> Result<bool> {
        let record = Record {
            redemption_work_version: 1,
            event: Event::Result {
                key,
                submitted: Submission {
                    transaction,
                    at: transport::timestamp()?,
                    uid,
                    approval: approval.into(),
                },
            },
        };
        if self.account.validate_redemption_work(&record).is_err() {
            return Ok(false);
        }
        self.record_redemption_work(record.event)?;
        Ok(true)
    }
}
