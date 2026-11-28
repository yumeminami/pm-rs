//! The exclusive owner supplies history from a verified, journal-derived index.
use super::{
    archive::{admission_keys, Capsule, Historical, Key},
    archive_store::Store,
    state::{Event, Input, State, EXECUTION_LIMIT},
};
use crate::{require, Error, Result};
use pm_feeds::LifecycleRequest;

pub(super) fn lookup(store: &mut Store, key: &Key) -> Result<Option<Capsule>> {
    let Some(bytes) = store.get(key.hash()?)? else {
        return Ok(None);
    };
    let value: Capsule = serde_json::from_slice(&bytes)?;
    require(
        value.version == 1
            && value.ordinal > 0
            && value.executions.len() <= EXECUTION_LIMIT
            && value.tracked.payout.is_some()
            && value.tracked.resolution.is_some()
            && key.matches(&value)?,
        "paired archive capsule identity",
    )?;
    Ok(Some(value))
}
pub(super) fn historical(state: &State, event: &Event, store: &mut Store) -> Result<Historical> {
    store.check()?;
    if state.history.is_none() {
        return Ok(Historical::default());
    }
    let mut h = Historical {
        input_hash: Some(super::owner::hash(event)?),
        ..Historical::default()
    };
    match &event.input {
        Input::Finality { execution, .. } if state.rows.iter().all(|r| r.id != *execution) => {
            if let Some(c) = lookup(store, &Key::Execution(*execution))? {
                h.execution = Some(
                    c.executions
                        .into_iter()
                        .find(|r| r.id == *execution)
                        .ok_or(Error::Invalid("paired archived execution missing"))?,
                );
            }
        }
        Input::CycleReply { reply, .. } => {
            reply.validate()?;
            if reply.status != 200 || reply.fault.is_some() {
                return Ok(h);
            }
            let cycle = state
                .cycle
                .as_ref()
                .ok_or(Error::Invalid("paired archive cycle"))?;
            match &reply.request {
                LifecycleRequest::Discover { slug } => {
                    if let Ok(data) = pm_feeds::discover_market(
                        reply.body.as_bytes(),
                        &cycle.policy.gamma_origin,
                        slug,
                    ) {
                        if let Ok(keys) = admission_keys(&data) {
                            for key in keys {
                                h.collision |= lookup(store, &key)?.is_some();
                            }
                        }
                    }
                }
                LifecycleRequest::Resolve { condition }
                    if cycle
                        .markets
                        .values()
                        .all(|m| m.metadata.condition != *condition) =>
                {
                    h.condition = lookup(store, &Key::Condition(*condition))?;
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(h)
}
