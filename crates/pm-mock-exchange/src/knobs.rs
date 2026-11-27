//! Deterministic fault configuration and process-local first-read tracking.
use crate::{hash::Word, Error, Result};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub struct Knobs {
    pub drop_reply: bool,
    pub list_lag: u64,
    pub fill_during_cancel: bool,
    pub fill_during_cancel_partial: bool,
    pub get_null: bool,
    pub s5c: Option<FirstRead>,
    pub s5d: bool,
    pub user_scoped_404: bool,
    pub invalid_status: bool,
    pub hold_until: Option<PathBuf>,
    pub(crate) seen: BTreeSet<Word>,
}
#[derive(Clone, Copy)]
pub enum FirstRead {
    NotFound,
    Null,
}

pub(crate) fn now_ns() -> Result<u128> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::BadRequest)?
        .as_nanos())
}
