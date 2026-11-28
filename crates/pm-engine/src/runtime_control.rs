//! Durable operator state. Session starts always pause; replay never resumes I/O.
use crate::{require, Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Start,
    Pause,
    Resume,
    Shutdown,
    CancelAll,
    CancelAllFinished,
    EnableMaintenance,
}
fn is_false(value: &bool) -> bool {
    !value
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct State {
    #[serde(default, skip_serializing_if = "is_false")]
    pub maintenance: bool,
    pub session: u64,
    pub paused: bool,
    pub cancel_all: bool,
    pub action: Action,
    pub actor_uid: u32,
    pub request_id: String,
    pub reason: String,
    pub at: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub runtime_control: u8,
    pub after: State,
}
pub fn plan(previous: Option<&State>, mut next: State) -> Result<Record> {
    require(
        pm_ctl::valid_id(&next.request_id) && pm_ctl::valid_reason(&next.reason) && next.at > 0,
        "runtime control fields",
    )?;
    let session = previous.map_or(0, |s| s.session);
    if next.action == Action::Start {
        require(
            next.session
                == session
                    .checked_add(1)
                    .ok_or(Error::Invalid("runtime session exhausted"))?,
            "runtime start session",
        )?;
        next.paused = true;
        next.cancel_all = previous.is_some_and(|s| s.cancel_all);
        next.maintenance = previous.is_some_and(|s| s.maintenance);
    } else {
        let current = previous.ok_or(Error::Invalid("runtime control without start"))?;
        require(next.session == session, "stale runtime session")?;
        next.paused = current.paused;
        next.cancel_all = current.cancel_all;
        next.maintenance = current.maintenance;
        match next.action {
            Action::Resume => {
                require(
                    !current.cancel_all && pm_ctl::valid_id(&next.reason),
                    "resume requires approval and completed cancel-all",
                )?;
                next.paused = false;
            }
            Action::Pause | Action::Shutdown => next.paused = true,
            Action::CancelAll => {
                next.paused = true;
                next.cancel_all = true;
            }
            Action::CancelAllFinished => {
                require(current.cancel_all, "no cancel-all job")?;
                next.cancel_all = false;
            }
            Action::EnableMaintenance => {
                require(
                    current.paused,
                    "maintenance enrollment requires paused runtime",
                )?;
                next.maintenance = true;
            }
            Action::Start => return Err(Error::Invalid("runtime start branch")),
        }
    }
    Ok(Record {
        runtime_control: 1,
        after: next,
    })
}
pub fn apply(previous: &mut Option<State>, record: &Record) -> Result<()> {
    require(
        record.runtime_control == 1,
        "unsupported runtime control schema",
    )?;
    let expected = plan(previous.as_ref(), record.after.clone())?;
    require(expected.after == record.after, "runtime decision mismatch")?;
    *previous = Some(expected.after);
    Ok(())
}
