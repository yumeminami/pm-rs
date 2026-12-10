//! One order owns lifecycle and financial progress across execution adapters.
//! Observe on a copy: invalid evidence cannot partly close or release an order.
//! No send authority lives here. See docs/SHARED_ORDER_LIFECYCLE.md.
use crate::{apply, OrderEvent, OrderState};
use pm_ledger::ExecutionChange;
use pm_risk::{ExecutionTotals, OrderRisk};
use pm_types::{Qty, TypesError};

type Result<T> = core::result::Result<T, TypesError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "account-checkpoint",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct Order {
    state: OrderState,
    risk: OrderRisk,
}
impl Order {
    /// Data-only recovery of a journal-verified historical terminal context.
    /// Lifecycle and risk must agree; no submission capability is constructed.
    pub fn from_terminal_checkpoint(state: OrderState, risk: OrderRisk) -> Result<Self> {
        let order = Self { state, risk };
        if !order.terminal() || !order.risk.is_closed() {
            return Err(TypesError::InvalidTransition);
        }
        Ok(order)
    }
    /// The caller's journal commits before publication or adapter dispatch.
    pub fn prepared(risk: OrderRisk) -> Result<Self> {
        if risk.is_closed()
            || risk.needs_reconcile()
            || risk.matched() != 0
            || risk.totals() != ExecutionTotals::default()
        {
            return Err(TypesError::InvalidTransition);
        }
        Ok(Self {
            state: OrderState::Unknown,
            risk,
        })
    }
    pub fn state(&self) -> OrderState {
        self.state
    }
    pub fn risk(&self) -> &OrderRisk {
        &self.risk
    }
    pub fn terminal(&self) -> bool {
        matches!(
            self.state,
            OrderState::Matched
                | OrderState::Canceled
                | OrderState::Released
                | OrderState::Rejected
        )
    }
    pub fn active(&self) -> bool {
        !self.terminal()
    }
    pub fn waiting(&self) -> bool {
        self.state == OrderState::Unknown
    }
    fn apply_event(&mut self, event: OrderEvent) -> Result<()> {
        self.state = apply(Some(self.state), event)?.ok_or(TypesError::InvalidTransition)?;
        if self.terminal() {
            self.risk.close();
        }
        Ok(())
    }
    pub fn transition(&mut self, event: OrderEvent) -> Result<()> {
        // Reversal needs the canonical execution transition, not a status label.
        if event == OrderEvent::ExecutionReversed {
            return Err(TypesError::InvalidTransition);
        }
        let mut next = *self;
        if let OrderEvent::Partial(q) | OrderEvent::Full(q) | OrderEvent::Canceled(Some(q)) = event
        {
            next.risk.observe_matched(q.micros())?;
        }
        next.apply_event(event)?;
        *self = next;
        Ok(())
    }
    /// A normalized observation; inconclusive status never proves terminality.
    /// `definitive` means authoritative order evidence, not an elapsed deadline.
    pub fn observe_state(
        &mut self,
        state: OrderState,
        matched: i64,
        definitive: bool,
    ) -> Result<()> {
        let mut next = *self;
        next.risk.observe_matched(matched)?;
        if state != next.state {
            let event = match state {
                OrderState::Ack => OrderEvent::PlaceAccepted,
                OrderState::Live => OrderEvent::Adopted,
                OrderState::PartiallyFilled => OrderEvent::Partial(Qty::new(matched)?),
                OrderState::Matched => OrderEvent::Full(Qty::new(matched)?),
                OrderState::Canceled => OrderEvent::Canceled(Qty::new(matched).ok()),
                OrderState::CancelUnknown => OrderEvent::CancelReplyLost,
                OrderState::Rejected => OrderEvent::PlaceRejected,
                OrderState::Unknown => OrderEvent::Inconclusive,
                _ => return Err(TypesError::InvalidTransition),
            };
            next.apply_event(event)?;
        }
        if definitive {
            next.risk.reconciled();
        }
        *self = next;
        Ok(())
    }
    /// The adapter has confirmed cancellation. Preserve an existing terminal
    /// outcome and all known matches; clearing reconciliation cannot erase debt.
    pub fn cancel_confirmed(&mut self) -> Result<()> {
        let state = if self.terminal() {
            self.state
        } else {
            OrderState::Canceled
        };
        self.observe_state(state, self.risk.matched(), true)
    }
    pub fn projected(&self, change: ExecutionChange) -> Result<Self> {
        let mut next = *self;
        next.risk = self.risk.projected(change)?;
        if change.reversed() {
            next.apply_event(OrderEvent::ExecutionReversed)?;
        }
        Ok(next)
    }
    pub fn observe_execution(&mut self, change: ExecutionChange) -> Result<()> {
        *self = self.projected(change)?;
        Ok(())
    }
}
