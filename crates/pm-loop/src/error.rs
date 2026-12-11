//! Job: Describe failures at the core loop boundary.
//! Why: An uncertain request must survive a serial sender restart.
//! Guarantees: Numeric overflow stays distinct from invalid input.
//! Failure: An unknown outcome calls for reconciliation before quoting.
//! Rejected: Resending an order after an ambiguous reply.
//! Design: DESIGN.md section 14.1

/// Failure reported by a loop operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopError {
    /// Operation reserved by the design.
    Unimplemented(&'static str),
    /// Input violates a domain constraint.
    Invalid(&'static str),
    /// A calculation exceeds its integer range.
    Overflow,
    /// The observation is too old for a decision.
    Stale,
    /// The outcome needs reconciliation.
    Unknown,
}
/// Result shared by loop operations.
pub type Result<T> = core::result::Result<T, LoopError>;
impl From<pm_types::TypesError> for LoopError {
    fn from(error: pm_types::TypesError) -> Self {
        use pm_types::TypesError;
        match error {
            TypesError::Format => Self::Invalid("Format"),
            TypesError::Precision => Self::Invalid("Precision"),
            TypesError::Overflow => Self::Overflow,
            TypesError::OutOfRange => Self::Invalid("OutOfRange"),
            TypesError::Zero => Self::Invalid("Zero"),
            TypesError::BadExpiration => Self::Invalid("BadExpiration"),
            TypesError::BufferTooSmall => Self::Invalid("BufferTooSmall"),
            TypesError::InvalidTransition => Self::Invalid("InvalidTransition"),
            TypesError::UnknownOrder => Self::Invalid("UnknownOrder"),
        }
    }
}
