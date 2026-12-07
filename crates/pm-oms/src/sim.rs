//! Pure counterfactual matching, not venue evidence. See docs/PAPER_EXECUTION.md.
//! One print shares its volume across price/time queues. Quotes alone never fill.
use crate::{OrderState, Submission, SubmissionError};
use alloc::{
    collections::{BTreeMap, VecDeque},
    vec::Vec,
};
use pm_types::{DepthBook, Intent, IntentId, OrderType, Price, Qty, Side, TypesError};

mod calibrated;
mod depth;
pub use calibrated::{
    CalibratedFill, CalibratedOrder, CalibratedResult, CalibratedSample, CalibratedTerminal,
};
use depth::Depth;

pub const ORDER_LIMIT: usize = 512;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Conservative,
    Optimistic,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Amount(TypesError),
    InvalidSubmission(SubmissionError),
    Capacity,
    Duplicate,
    BookRequired,
    SelfCross,
    PostOnly,
}
impl From<TypesError> for Error {
    fn from(e: TypesError) -> Self {
        Self::Amount(e)
    }
}
pub type Result<T> = core::result::Result<T, Error>;
fn length(out: &mut Vec<u8>, value: usize) -> Result<()> {
    out.extend(
        u32::try_from(value)
            .map_err(|_| TypesError::Overflow)?
            .to_le_bytes(),
    );
    Ok(())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    pub id: IntentId,
    pub price: Price,
    pub shares: i64,
    pub cash: i64,
    pub maker: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    pub intent: Intent,
    pub arrived_ms: u64,
    /// Shares for share orders; collateral micros for BUY budgets.
    pub remaining: i64,
    pub matched_shares: i64,
    pub matched_cash: i64,
    pub state: OrderState,
}
impl Order {
    pub fn active(&self) -> bool {
        matches!(self.state, OrderState::Live | OrderState::PartiallyFilled)
    }
    fn new(intent: Intent, arrived_ms: u64) -> Self {
        Self {
            intent,
            arrived_ms,
            remaining: intent
                .budget()
                .map_or(intent.signed_shares().micros(), |b| b.cash().micros()),
            matched_shares: 0,
            matched_cash: 0,
            state: OrderState::Live,
        }
    }
    fn apply(&mut self, price: Price, shares: i64, maker: bool) -> Result<Fill> {
        let cash = collateral(price, shares, self.intent.side() == Side::Buy)?;
        if cash == 0 {
            return Err(TypesError::Precision.into());
        }
        self.remaining = self
            .remaining
            .checked_sub(if self.intent.budget().is_some() {
                cash
            } else {
                shares
            })
            .filter(|n| *n >= 0)
            .ok_or(TypesError::OutOfRange)?;
        self.matched_shares = self
            .matched_shares
            .checked_add(shares)
            .ok_or(TypesError::Overflow)?;
        self.matched_cash = self
            .matched_cash
            .checked_add(cash)
            .ok_or(TypesError::Overflow)?;
        self.state = if self.remaining == 0 {
            OrderState::Matched
        } else {
            OrderState::PartiallyFilled
        };
        Ok(Fill {
            id: self.intent.id(),
            price,
            shares,
            cash,
            maker,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    External(i64),
    Own(IntentId),
}
type Lane = VecDeque<Segment>;
type Key = (bool, Price);
fn key(side: Side, price: Price) -> Key {
    (side == Side::Buy, price)
}
fn append_external(lane: &mut Lane, quantity: i64) -> Result<()> {
    if quantity <= 0 {
        return Ok(());
    }
    if let Some(Segment::External(old)) = lane.back_mut() {
        *old = old.checked_add(quantity).ok_or(TypesError::Overflow)?;
    } else {
        lane.push_back(Segment::External(quantity));
    }
    Ok(())
}
pub fn collateral(price: Price, shares: i64, ceil: bool) -> Result<i64> {
    if !(1..=9999).contains(&price.pips()) || shares <= 0 {
        return Err(TypesError::OutOfRange.into());
    }
    let n = i128::from(price.pips())
        .checked_mul(i128::from(shares))
        .ok_or(TypesError::Overflow)?;
    let n = if ceil {
        n.checked_add(9999).ok_or(TypesError::Overflow)?
    } else {
        n
    };
    i64::try_from(n / 10_000).map_err(|_| TypesError::Overflow.into())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matcher {
    model: Model,
    depth: Depth,
    orders: BTreeMap<IntentId, Order>,
    lanes: BTreeMap<Key, Lane>,
    retired_through: u64,
}
impl Matcher {
    pub fn new(model: Model) -> Self {
        Self {
            model,
            depth: Depth::default(),
            orders: BTreeMap::new(),
            lanes: BTreeMap::new(),
            retired_through: 0,
        }
    }
    pub fn order(&self, id: IntentId) -> Option<&Order> {
        self.orders.get(&id)
    }
    pub fn orders(&self) -> impl Iterator<Item = &Order> {
        self.orders.values()
    }
    /// Discard terminal objects without changing live queues or shadow depth.
    /// The caller must never submit another intent through `through`, including
    /// an older intent that has not arrived yet. Existing active orders survive.
    /// The cutoff can cover gaps in this matcher's globally allocated ID range.
    pub fn retire_terminal_through(&mut self, through: u64) -> Result<usize> {
        if through < self.retired_through {
            return Err(TypesError::OutOfRange.into());
        }
        for segment in self.lanes.values().flatten() {
            if let Segment::Own(id) = segment {
                if !self.orders.get(id).is_some_and(Order::active) {
                    return Err(TypesError::UnknownOrder.into());
                }
            }
        }
        let before = self.orders.len();
        self.orders
            .retain(|id, order| id.get() > through || order.active());
        self.retired_through = through;
        Ok(before.saturating_sub(self.orders.len()))
    }
    pub fn ready(&self) -> bool {
        self.depth.observed.timestamp_ms().is_some()
    }
    pub fn observe(&mut self, book: &DepthBook) -> Result<()> {
        let mut next = self.clone();
        let changes = next.depth.observe(book)?;
        if next.model == Model::Conservative {
            for (side, price, increase) in changes {
                if let Some(lane) = next.lanes.get_mut(&key(side, price)) {
                    append_external(lane, increase)?;
                }
            }
        }
        *self = next;
        Ok(())
    }
    pub fn cancel(&mut self, id: IntentId) -> Result<()> {
        let order = self.orders.get_mut(&id).ok_or(TypesError::UnknownOrder)?;
        if !order.active() {
            return Ok(());
        }
        order.state = OrderState::Canceled;
        let k = key(order.intent.side(), order.intent.price());
        if let Some(lane) = self.lanes.get_mut(&k) {
            lane.retain(|s| !matches!(s,Segment::Own(value) if *value==id));
            if !lane.iter().any(|s| matches!(s, Segment::Own(_))) {
                self.lanes.remove(&k);
            }
        }
        Ok(())
    }
    pub fn gap(&mut self) {
        self.depth = Depth::default();
        self.lanes.clear();
        for order in self.orders.values_mut().filter(|o| o.active()) {
            order.state = OrderState::Canceled;
        }
    }
    pub fn submit(&mut self, intent: Intent, post_only: bool) -> Result<Vec<Fill>> {
        self.submit_at(intent, post_only, 0)
    }
    pub fn submit_at(
        &mut self,
        intent: Intent,
        post_only: bool,
        arrived_ms: u64,
    ) -> Result<Vec<Fill>> {
        self.submit_order_at(
            Submission::new(intent, post_only).map_err(Error::InvalidSubmission)?,
            arrived_ms,
        )
    }
    pub fn submit_order_at(
        &mut self,
        submission: Submission,
        arrived_ms: u64,
    ) -> Result<Vec<Fill>> {
        self.submit_with_queue(submission, arrived_ms, 0)
    }

    /// Add a conservative allowance for unseen volume ahead of a passive order.
    pub fn submit_maker_with_queue(
        &mut self,
        intent: Intent,
        arrived_ms: u64,
        extra_queue: Qty,
    ) -> Result<Vec<Fill>> {
        self.submit_with_queue(
            Submission::new(intent, true).map_err(Error::InvalidSubmission)?,
            arrived_ms,
            extra_queue.micros(),
        )
    }

    /// Remaining opposite depth executable within the given price, after simulated consumption.
    pub fn executable_depth(&self, side: Side, limit: Price) -> i64 {
        self.depth
            .opposite(side)
            .into_iter()
            .take_while(|(price, _)| match side {
                Side::Buy => *price <= limit,
                Side::Sell => *price >= limit,
            })
            .fold(0i64, |total, (_, amount)| total.saturating_add(amount))
    }

    fn submit_with_queue(
        &mut self,
        submission: Submission,
        arrived_ms: u64,
        extra_queue: i64,
    ) -> Result<Vec<Fill>> {
        let intent = submission.intent();
        let post_only = submission.post_only();
        if intent.id().get() <= self.retired_through || self.orders.contains_key(&intent.id()) {
            return Err(Error::Duplicate);
        }
        if self.orders.len() >= ORDER_LIMIT {
            return Err(Error::Capacity);
        }
        if !self.ready() {
            return Err(Error::BookRequired);
        }
        let crosses = |side: Side, price: Price| match side {
            Side::Buy => price <= intent.price(),
            Side::Sell => price >= intent.price(),
        };
        if self.orders.values().any(|o| {
            o.active()
                && o.intent.side() != intent.side()
                && crosses(intent.side(), o.intent.price())
        }) {
            return Err(Error::SelfCross);
        }
        let levels = self.depth.opposite(intent.side());
        // Venue post-only uses the displayed market, even where this simulation
        // has already depleted shadow liquidity.
        let best = if intent.side() == Side::Buy {
            self.depth.observed.best_ask()
        } else {
            self.depth.observed.best_bid()
        };
        if post_only && best.is_some_and(|(p, _)| crosses(intent.side(), p)) {
            return Err(Error::PostOnly);
        }
        let mut next = self.clone();
        let original = Order::new(intent, arrived_ms);
        let mut order = original;
        let mut fills = Vec::new();
        for (price, available) in levels {
            if !crosses(intent.side(), price) || order.remaining == 0 {
                break;
            }
            let wanted = if intent.budget().is_some() {
                i64::try_from(
                    (i128::from(order.remaining)
                        .checked_mul(10_000)
                        .ok_or(TypesError::Overflow)?
                        .checked_div(i128::from(price.pips()))
                        .ok_or(TypesError::OutOfRange)?)
                    .min(i128::from(available)),
                )
                .map_err(|_| TypesError::Overflow)?
            } else {
                order.remaining
            };
            let quantity = available.min(wanted);
            if quantity <= 0 || collateral(price, quantity, intent.side() == Side::Buy)? == 0 {
                continue;
            }
            fills.push(order.apply(price, quantity, false)?);
            next.depth.consume(intent.side(), price, quantity)?;
        }
        if intent.order_type() == OrderType::Fok && order.remaining != 0 {
            let mut rejected = original;
            rejected.state = OrderState::Canceled;
            self.orders.insert(intent.id(), rejected);
            return Ok(Vec::new());
        }
        if order.remaining > 0 {
            if intent.order_type().can_rest() {
                let k = key(intent.side(), intent.price());
                if !next.lanes.contains_key(&k) {
                    let mut lane = Lane::new();
                    if next.model == Model::Conservative {
                        append_external(
                            &mut lane,
                            next.depth.displayed(intent.side(), intent.price()),
                        )?;
                    }
                    next.lanes.insert(k, lane);
                }
                let lane = next.lanes.get_mut(&k).ok_or(Error::BookRequired)?;
                if extra_queue > 0 {
                    append_external(lane, extra_queue)?;
                }
                lane.push_back(Segment::Own(intent.id()));
            } else {
                order.state = OrderState::Canceled;
            }
        }
        next.orders.insert(intent.id(), order);
        *self = next;
        Ok(fills)
    }
    pub fn trade(&mut self, aggressor: Side, price: Price, shares: i64) -> Result<Vec<Fill>> {
        self.trade_at(aggressor, price, shares, u64::MAX)
    }
    pub fn trade_at(
        &mut self,
        aggressor: Side,
        price: Price,
        shares: i64,
        at_ms: u64,
    ) -> Result<Vec<Fill>> {
        collateral(price, shares, true)?;
        if !self.ready() {
            return Err(Error::BookRequired);
        }
        let maker = if aggressor == Side::Buy {
            Side::Sell
        } else {
            Side::Buy
        };
        let mut keys: Vec<_> = self
            .lanes
            .keys()
            .copied()
            .filter(|(buy, p)| {
                *buy == (maker == Side::Buy)
                    && if maker == Side::Buy {
                        *p >= price
                    } else {
                        *p <= price
                    }
            })
            .collect();
        if maker == Side::Buy {
            keys.reverse();
        }
        let mut next = self.clone();
        let mut left = shares;
        let mut fills = Vec::new();
        for k in keys {
            if left == 0 {
                break;
            }
            let lane = next.lanes.get_mut(&k).ok_or(Error::BookRequired)?;
            // A print from before the first live own quote also predates
            // the queue measured for that quote. Do not spend its queue.
            if !lane.iter().any(|segment| match segment {
                Segment::Own(id) => next
                    .orders
                    .get(id)
                    .is_some_and(|order| order.arrived_ms <= at_ms),
                Segment::External(_) => false,
            }) {
                continue;
            }
            while left > 0 {
                match lane.front().cloned() {
                    None => break,
                    Some(Segment::External(q)) => {
                        let spent = q.min(left);
                        left = left.checked_sub(spent).ok_or(TypesError::Overflow)?;
                        lane.pop_front();
                        if spent < q {
                            lane.push_front(Segment::External(
                                q.checked_sub(spent).ok_or(TypesError::Overflow)?,
                            ));
                        }
                    }
                    Some(Segment::Own(id)) => {
                        let order = next.orders.get_mut(&id).ok_or(TypesError::UnknownOrder)?;
                        // A delayed public print cannot fill an order which did
                        // not exist at that print's source timestamp.
                        if order.arrived_ms > at_ms {
                            break;
                        }
                        let quantity = left.min(order.remaining);
                        if collateral(k.1, quantity, maker == Side::Buy)? == 0 {
                            break;
                        }
                        fills.push(order.apply(k.1, quantity, true)?);
                        left = left.checked_sub(quantity).ok_or(TypesError::Overflow)?;
                        if order.remaining == 0 {
                            lane.pop_front();
                        }
                    }
                }
            }
        }
        next.lanes
            .retain(|_, lane| lane.iter().any(|s| matches!(s, Segment::Own(_))));
        *self = next;
        Ok(fills)
    }
    /// Canonical, versioned state bytes include invisible depth and queue position.
    /// They identify simulation state, never a signature or exchange order hash.
    pub fn state_bytes(&self) -> Result<Vec<u8>> {
        let mut out = b"paper-matcher-1".to_vec();
        out.push(u8::from(self.model == Model::Optimistic));
        self.depth.encode(&mut out)?;
        length(&mut out, self.orders.len())?;
        for o in self.orders.values() {
            out.extend(o.intent.id().get().to_le_bytes());
            out.extend(o.arrived_ms.to_le_bytes());
            out.extend(o.intent.instrument().bytes());
            out.push(u8::from(o.intent.side() == Side::Buy));
            out.extend(o.intent.price().pips().to_le_bytes());
            out.extend(o.intent.signed_shares().micros().to_le_bytes());
            out.extend(
                o.intent
                    .budget()
                    .map_or(0, |b| b.cash().micros())
                    .to_le_bytes(),
            );
            out.extend(o.intent.expiration().seconds().to_le_bytes());
            out.push(match o.intent.order_type() {
                OrderType::Gtd => 1,
                OrderType::Fak => 2,
                OrderType::Fok => 3,
                OrderType::Gtc => 4,
            });
            out.extend(o.remaining.to_le_bytes());
            out.extend(o.matched_shares.to_le_bytes());
            out.extend(o.matched_cash.to_le_bytes());
            out.push(match o.state {
                OrderState::Live => 1,
                OrderState::PartiallyFilled => 2,
                OrderState::Matched => 3,
                _ => 4,
            });
        }
        length(&mut out, self.lanes.len())?;
        for ((buy, price), lane) in &self.lanes {
            out.push(u8::from(*buy));
            out.extend(price.pips().to_le_bytes());
            length(&mut out, lane.len())?;
            for segment in lane {
                match segment {
                    Segment::External(q) => {
                        out.push(1);
                        out.extend(q.to_le_bytes());
                    }
                    Segment::Own(id) => {
                        out.push(2);
                        out.extend(id.get().to_le_bytes());
                    }
                }
            }
        }
        if self.retired_through != 0 {
            out.extend(b"terminal-retention-1");
            out.extend(self.retired_through.to_le_bytes());
        }
        Ok(out)
    }
}
