//! Registry classes determine commit durability. Reject unassigned kinds
//! instead of guessing their sync requirements.
pub(crate) const PREPARED: u16 = 3;
pub(crate) const CANCEL: u16 = 8;
pub(crate) const SEGMENT_START: u16 = 1024;
pub(crate) enum Class {
    Fact,
    Input,
    Run,
    Diagnostic,
}
pub(crate) fn class(kind: u16) -> Option<Class> {
    Some(match kind {
        1..=17 | SEGMENT_START => Class::Fact,
        256..=259 => Class::Input,
        512..=515 => Class::Run,
        768 => Class::Diagnostic,
        _ => return None,
    })
}
