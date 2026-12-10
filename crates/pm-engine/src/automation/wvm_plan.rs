//! Compact plans are independently resimulated on recovery. Delayed full-state
//! audits refer to an exact strategy sequence, even across intervening money records.
use super::*;
use crate::Error;
use std::collections::VecDeque;
use std::sync::mpsc;

// Bounds the number of pairs of immutable account snapshots held by the auditor.
const LIMIT: usize = 4;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub wvm_plan_version: u8,
    pub event: Event,
    pub decisions: Decisions,
}

#[derive(Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Audit {
    wvm_audit_sequence: u64,
    before: [u8; 32],
    after: [u8; 32],
}

impl Account {
    pub(crate) fn plan_wvm(&self, event: Event) -> Result<(Self, Plan, PlanningTiming)> {
        require(
            self.automation_state()?.config.wvm_btc5(),
            "compact plan requires WVM",
        )?;
        let mut timing = PlanningTiming::default();
        let mut last = std::time::Instant::now();
        let (next, decisions) = self.plan_transition(&event, true, |field| {
            let end = std::time::Instant::now();
            *field(&mut timing) = end.duration_since(last);
            last = end;
        })?;
        Ok((
            next,
            Plan {
                wvm_plan_version: 2,
                event,
                decisions,
            },
            timing,
        ))
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Recovery(VecDeque<Audit>);
impl Recovery {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn plan(
        &mut self,
        account: &mut Account,
        record: Plan,
        cache: &mut DigestCache,
    ) -> Result<()> {
        require(record.wvm_plan_version == 2, "unknown WVM plan version")?;
        let seq = record.event.sequence;
        let (next, expected, _) = account.plan_wvm(record.event)?;
        require(
            record.decisions == expected.decisions,
            "WVM plan resimulation differs",
        )?;
        let audit = Audit {
            wvm_audit_sequence: seq,
            before: cache.digest(account)?,
            after: cache.digest(&next)?,
        };
        // A crash can end a session before its diagnostic hashes arrive. Every
        // such plan still goes through full resimulation and digest computation.
        require(
            self.0.len() < LIMIT,
            "too many unaudited WVM plans in session",
        )?;
        self.0.push_back(audit);
        *account = next;
        Ok(())
    }

    pub(crate) fn verify(&mut self, audit: &Audit) -> Result<()> {
        require(
            self.0.pop_front().as_ref() == Some(audit),
            "WVM deferred state digest differs",
        )
    }
}

pub(crate) struct Auditor {
    jobs: mpsc::SyncSender<(u64, Account, Account)>,
    results: mpsc::Receiver<Result<Audit>>,
    pending: usize,
}
impl Auditor {
    pub(crate) fn start() -> Result<Self> {
        let (jobs, incoming) = mpsc::sync_channel::<(u64, Account, Account)>(LIMIT);
        let (out, results) = mpsc::sync_channel(LIMIT);
        std::thread::Builder::new()
            .name("wvm-plan-audit".into())
            .spawn(move || {
                let mut cache = DigestCache::default();
                for (seq, before, after) in incoming {
                    let audit = (|| {
                        Ok(Audit {
                            wvm_audit_sequence: seq,
                            before: cache.digest(&before)?,
                            after: cache.digest(&after)?,
                        })
                    })();
                    if out.send(audit).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            results,
            pending: 0,
        })
    }
    pub(crate) fn submit(&mut self, seq: u64, before: Account, after: Account) -> Result<()> {
        require(self.pending < LIMIT, "WVM audit capacity")?;
        self.jobs
            .try_send((seq, before, after))
            .map_err(|_| Error::Invalid("WVM audit worker unavailable"))?;
        self.pending = self.pending.saturating_add(1);
        Ok(())
    }
    pub(crate) fn pending(&self) -> usize {
        self.pending
    }
    pub(crate) fn collect(&mut self, finish: bool) -> Result<Vec<Audit>> {
        let mut audits = Vec::new();
        while self.pending > 0 {
            let result = if finish || self.pending == LIMIT {
                self.results
                    .recv()
                    .map_err(|_| Error::Invalid("WVM audit worker stopped"))?
            } else {
                match self.results.try_recv() {
                    Ok(result) => result,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(_) => return Err(Error::Invalid("WVM audit worker stopped")),
                }
            };
            audits.push(result?);
            self.pending = self.pending.saturating_sub(1);
        }
        Ok(audits)
    }
}
