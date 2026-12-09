//! Reuse the canonical JSON of unchanged windows during checked replay.
use super::{hash, State, Window};
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{value::RawValue, Value};
use std::collections::BTreeMap;

#[derive(Serialize)]
#[serde(transparent)]
struct CachedWindow {
    #[serde(skip)]
    window: Window,
    encoded: Box<RawValue>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Field<'a> {
    Value(&'a Value),
    Windows(&'a BTreeMap<String, CachedWindow>),
}

#[derive(Default)]
pub(super) struct Cache {
    windows: BTreeMap<String, CachedWindow>,
}

impl Cache {
    pub(super) fn digest(&mut self, state: &State) -> Result<[u8; 32]> {
        self.windows
            .retain(|condition, _| state.windows.contains_key(condition));
        for (condition, window) in &state.windows {
            if self
                .windows
                .get(condition)
                .is_some_and(|entry| entry.window == *window)
            {
                continue;
            }
            // Conversion through Value reproduces the legacy nested key order.
            let encoded = serde_json::value::to_raw_value(&serde_json::to_value(window)?)?;
            self.windows.insert(
                condition.clone(),
                CachedWindow {
                    window: window.clone(),
                    encoded,
                },
            );
        }
        let view = state.view_without_windows()?;
        let map = view
            .as_object()
            .ok_or(Error::Invalid("paper digest projection"))?;
        let mut fields: BTreeMap<&str, _> = map
            .iter()
            .map(|(key, value)| (key.as_str(), Field::Value(value)))
            .collect();
        fields.insert("windows", Field::Windows(&self.windows));
        let digest = hash(&fields)?;
        #[cfg(test)]
        crate::require(
            digest == hash(&state.view()?)?,
            "cached Paper digest differs",
        )?;
        Ok(digest)
    }
}
