//! Shared execution instructions for paper and authenticated orders.
//! Post-only is outside EIP-712: persist and verify it separately. See
//! docs/POST_ONLY_EXECUTION.md for the receipt and outbound checks.
use pm_types::{Intent, OrderType};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubmissionError {
    PostOnlyRequiresRestingOrder,
}

pub fn check_order_options(kind: OrderType, post_only: bool) -> Result<(), SubmissionError> {
    if post_only && !kind.can_rest() {
        return Err(SubmissionError::PostOnlyRequiresRestingOrder);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Submission {
    intent: Intent,
    post_only: bool,
}
impl Submission {
    pub fn new(intent: Intent, post_only: bool) -> Result<Self, SubmissionError> {
        check_order_options(intent.order_type(), post_only)?;
        Ok(Self { intent, post_only })
    }
    pub fn intent(self) -> Intent {
        self.intent
    }
    pub fn post_only(self) -> bool {
        self.post_only
    }
}
