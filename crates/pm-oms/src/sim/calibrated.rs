//! Paper fill proposal for the deployed empirical Maker and top-of-book Taker model.
//! Terminal fills become ledger events only after the account admits the result.
use crate::strategy::{Book, PaperAction, PaperRole};
use pm_types::{BookLevel, Price, Qty, Side, TypesError};

#[derive(Clone, Copy, Debug)]
pub struct CalibratedSample {
    pub recorded_size_micros: i64,
    pub recorded_fill_micros: i64,
    pub delay_ms: u64,
    pub fractional_delay_ms: bool,
    pub refused: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CalibratedFill {
    pub price: Price,
    pub size: Qty,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalibratedTerminal {
    Refused,
    ZeroFill,
    Expired,
    AwayFromBid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalibratedResult {
    Fill(CalibratedFill),
    Closed(CalibratedTerminal),
}

#[derive(Clone, Debug)]
pub struct CalibratedOrder {
    side: Side,
    role: PaperRole,
    price: Price,
    quantity_micros: i64,
    eligible: bool,
    refused: bool,
    queue_through_ms: u64,
    due_ms: u64,
    end_ms: u64,
    finished: bool,
}

impl CalibratedOrder {
    pub fn new(
        action: PaperAction,
        book: Book,
        submitted_ms: u64,
        end_ms: u64,
        sample: Option<CalibratedSample>,
    ) -> super::Result<Self> {
        if submitted_ms >= end_ms {
            return Err(TypesError::BadExpiration.into());
        }
        if !(1..10_000).contains(&action.price_pips) {
            return Err(TypesError::OutOfRange.into());
        }
        let price = Price::new(action.price_pips);
        Qty::new(action.size_micros)?;
        let (quantity_micros, delay_ms, fractional_delay_ms, eligible, refused) =
            match (action.role, sample) {
                (PaperRole::Taker, None) => (action.size_micros, 250, false, true, false),
                (PaperRole::Maker, Some(sample)) => {
                    Qty::new(sample.recorded_size_micros)?;
                    if !(0..=sample.recorded_size_micros).contains(&sample.recorded_fill_micros) {
                        return Err(TypesError::OutOfRange.into());
                    }
                    let size = i128::from(action.size_micros)
                        .checked_mul(sample.recorded_fill_micros.into())
                        .and_then(|size| size.checked_div(sample.recorded_size_micros.into()))
                        .and_then(|size| i64::try_from(size).ok())
                        .ok_or(TypesError::Overflow)?;
                    let refused =
                        sample.refused || book.ask_pips.is_none_or(|ask| action.price_pips >= ask);
                    (
                        size,
                        sample.delay_ms,
                        sample.fractional_delay_ms,
                        book.bid_pips.is_some_and(|bid| action.price_pips >= bid),
                        refused,
                    )
                }
                _ => return Err(TypesError::InvalidTransition.into()),
            };
        let queue_through_ms = submitted_ms.saturating_add(delay_ms);
        let due_ms = queue_through_ms
            .saturating_add(u64::from(fractional_delay_ms))
            .min(end_ms);
        Ok(Self {
            side: action.side,
            role: action.role,
            price,
            quantity_micros,
            eligible,
            refused,
            queue_through_ms,
            due_ms,
            end_ms,
            finished: false,
        })
    }

    pub fn due_ms(&self) -> u64 {
        self.due_ms
    }

    pub fn eligible(&self) -> bool {
        self.eligible
    }

    pub fn can_join_bid(&self, now_ms: u64, book: Book) -> bool {
        self.role == PaperRole::Maker
            && !self.finished
            && !self.eligible
            && now_ms <= self.due_ms
            && now_ms <= self.queue_through_ms
            && book.fresh(now_ms)
            && book.bid_pips.is_some_and(|bid| bid <= self.price.pips())
    }

    /// Deployed WVM Paper delivers a taker signal against its submitted level.
    pub fn immediate_taker(self, at_ms: u64) -> super::Result<Self> {
        self.with_taker_delay(at_ms, 0)
    }

    pub fn with_taker_delay(mut self, submitted_ms: u64, delay_ms: u64) -> super::Result<Self> {
        if self.role != PaperRole::Taker || self.finished || submitted_ms >= self.end_ms {
            return Err(TypesError::InvalidTransition.into());
        }
        self.due_ms = submitted_ms.saturating_add(delay_ms).min(self.end_ms);
        Ok(self)
    }

    pub fn uses_depth(&self) -> bool {
        self.role == PaperRole::Taker
    }

    /// `level` is the executable top ask for BUY or top bid for SELL, from fresh depth.
    pub fn poll(
        &mut self,
        now_ms: u64,
        book: Book,
        level: Option<BookLevel>,
        full_taker: bool,
    ) -> Option<CalibratedResult> {
        if self.finished {
            return None;
        }
        if self.can_join_bid(now_ms, book) {
            self.eligible = true;
        }
        if now_ms < self.due_ms {
            return None;
        }
        self.finished = true;
        let terminal = if now_ms >= self.end_ms {
            CalibratedTerminal::Expired
        } else if !self.eligible {
            CalibratedTerminal::AwayFromBid
        } else if self.refused {
            CalibratedTerminal::Refused
        } else {
            let fill = match self.role {
                PaperRole::Maker => {
                    Qty::new(self.quantity_micros)
                        .ok()
                        .map(|size| CalibratedFill {
                            price: self.price,
                            size,
                        })
                }
                PaperRole::Taker => level.and_then(|(price, visible)| {
                    let compatible = match self.side {
                        Side::Buy => price <= self.price,
                        Side::Sell => price >= self.price,
                    };
                    if !compatible || (full_taker && visible.micros() < self.quantity_micros) {
                        return None;
                    }
                    Qty::new(self.quantity_micros.min(visible.micros()))
                        .ok()
                        .map(|size| CalibratedFill { price, size })
                }),
            };
            if let Some(fill) = fill {
                return Some(CalibratedResult::Fill(fill));
            }
            CalibratedTerminal::ZeroFill
        };
        Some(CalibratedResult::Closed(terminal))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[allow(clippy::disallowed_macros, reason = "Unit test assertions")]
mod tests {
    use super::*;
    use crate::strategy::Outcome;

    fn action(role: PaperRole, side: Side) -> PaperAction {
        PaperAction {
            outcome: Outcome::Up,
            side,
            role,
            price_pips: 4500,
            size_micros: 5_000_000,
            reason: "fixture",
        }
    }

    fn book(bid: u32, ask: u32, at: u64) -> Book {
        Book {
            bid_pips: Some(bid),
            ask_pips: Some(ask),
            depth_at_ms: Some(at),
            ..Book::default()
        }
    }

    #[test]
    fn maker_requires_an_eligible_bid_before_its_empirical_fill() {
        let sample = Some(CalibratedSample {
            recorded_size_micros: 15_000_000,
            recorded_fill_micros: 3_000_000,
            delay_ms: 750,
            fractional_delay_ms: false,
            refused: false,
        });
        let mut order = CalibratedOrder::new(
            action(PaperRole::Maker, Side::Buy),
            book(4600, 4700, 10000),
            10000,
            20000,
            sample,
        )
        .unwrap();
        assert_eq!(
            order.poll(10749, book(4500, 4600, 10700), None, false),
            None
        );
        // Once eligible, the deployed cohort delivers its sample even after the bid moves.
        assert_eq!(
            order.poll(10750, book(4700, 4800, 10750), None, false),
            Some(CalibratedResult::Fill(CalibratedFill {
                price: Price::new(4500),
                size: Qty::new(1_000_000).unwrap()
            }))
        );
        assert_eq!(order.poll(10751, Book::default(), None, false), None);
        let mut away = CalibratedOrder::new(
            action(PaperRole::Maker, Side::Buy),
            book(4600, 4700, 10000),
            10000,
            20000,
            sample,
        )
        .unwrap();
        assert_eq!(
            away.poll(10750, book(4400, 4500, 7000), None, false),
            Some(CalibratedResult::Closed(CalibratedTerminal::AwayFromBid))
        );
    }

    #[test]
    fn fractional_maker_deadline_closes_on_next_ms_without_extending_queue() {
        let mut order = CalibratedOrder::new(
            action(PaperRole::Maker, Side::Buy),
            book(4600, 4700, 10000),
            10000,
            20000,
            Some(CalibratedSample {
                recorded_size_micros: 5_000_000,
                recorded_fill_micros: 5_000_000,
                delay_ms: 751,
                fractional_delay_ms: true,
                refused: false,
            }),
        )
        .unwrap();
        assert_eq!(order.due_ms(), 10752);
        assert_eq!(
            order.poll(10751, book(4600, 4700, 10751), None, false),
            None
        );
        assert_eq!(
            order.poll(10752, book(4500, 4600, 10752), None, false),
            Some(CalibratedResult::Closed(CalibratedTerminal::AwayFromBid))
        );
    }

    #[test]
    fn taker_respects_side_limit_top_depth_and_window_end() {
        let mut buy = CalibratedOrder::new(
            action(PaperRole::Taker, Side::Buy),
            Book::default(),
            10000,
            20000,
            None,
        )
        .unwrap();
        let level = Some((Price::new(4400), Qty::new(2_000_000).unwrap()));
        assert_eq!(
            buy.poll(10250, Book::default(), level, false),
            Some(CalibratedResult::Fill(CalibratedFill {
                price: Price::new(4400),
                size: Qty::new(2_000_000).unwrap()
            }))
        );
        let mut sell = CalibratedOrder::new(
            action(PaperRole::Taker, Side::Sell),
            Book::default(),
            10000,
            20000,
            None,
        )
        .unwrap();
        assert_eq!(
            sell.poll(10250, Book::default(), level, false),
            Some(CalibratedResult::Closed(CalibratedTerminal::ZeroFill))
        );
        let mut expired = CalibratedOrder::new(
            action(PaperRole::Taker, Side::Buy),
            Book::default(),
            10000,
            10200,
            None,
        )
        .unwrap();
        assert_eq!(expired.due_ms(), 10200);
        assert_eq!(
            expired.poll(10200, Book::default(), level, false),
            Some(CalibratedResult::Closed(CalibratedTerminal::Expired))
        );
    }
}
