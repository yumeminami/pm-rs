//! Registry classes determine commit durability. Reject unassigned kinds
//! instead of guessing their sync requirements.
use crate::JournalError;
pub(crate) const PREPARED: u16 = 3;
pub(crate) const CANCEL: u16 = 8;
pub(crate) const SEGMENT_START: u16 = 1024;
pub(crate) enum Class {
    Fact,
    Input,
    Run,
    Diagnostic,
}
pub(crate) fn append_class(kind: u16) -> Result<Class, JournalError> {
    match kind {
        PREPARED | CANCEL | SEGMENT_START => Err(JournalError::WrongKind),
        1..=17 => Ok(Class::Fact),
        256..=259 => Ok(Class::Input),
        512..=515 => Ok(Class::Run),
        768 => Ok(Class::Diagnostic),
        _ => Err(JournalError::UnknownKind),
    }
}
