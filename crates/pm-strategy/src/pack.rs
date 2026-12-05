//! Drive account-local transitions in sorted strategy order. A failed
//! transition stops its account and preserves processing for the rest.
//! Rejected: concurrent processing with scheduler-dependent journal order.
use crate::{
    account::{Account, Record},
    event::*,
    market::Market,
    strategy::*,
};
use alloc::{boxed::Box, vec::Vec};

pub struct Pack {
    market: Market,
    accounts: Vec<(Box<dyn Strategy>, Account)>,
    last_tick_s: Option<u64>,
}

impl Pack {
    pub fn new(mut accounts: Vec<(Box<dyn Strategy>, Account)>) -> Option<Self> {
        accounts.sort_by_key(|(strategy, _)| strategy.id());
        let mut prior = None;
        for (strategy, account) in &accounts {
            if strategy.id() != account.id() || prior == Some(strategy.id()) {
                return None;
            }
            prior = Some(strategy.id());
        }
        if accounts.len() > 128 {
            return None;
        }
        Some(Self {
            market: Market::default(),
            accounts,
            last_tick_s: None,
        })
    }

    pub fn market(&self) -> &Market {
        &self.market
    }
    pub fn accounts(&self) -> impl Iterator<Item = (&dyn Strategy, &Account)> {
        self.accounts.iter().map(|(s, a)| (s.as_ref(), a))
    }

    pub fn apply(&mut self, event: Event) -> Vec<(StrategyId, Record)> {
        let mut output = Vec::new();
        while let Some(at_ms) = self
            .accounts
            .iter()
            .filter_map(|(_, a)| a.next_delayed_ms())
            .min()
        {
            if at_ms >= event.at_ms() {
                break;
            }
            self.apply_one(Event::Tick { at_ms }, false, &mut output);
        }
        self.apply_one(event, true, &mut output);
        output
    }

    fn apply_one(
        &mut self,
        event: Event,
        dispatch_signals: bool,
        output: &mut Vec<(StrategyId, Record)>,
    ) {
        if !self.market.apply(&event) {
            return;
        }
        let whole_tick = if let (true, Event::Tick { at_ms }) = (dispatch_signals, &event) {
            let second = at_ms.checked_div(1000);
            let new = second != self.last_tick_s;
            self.last_tick_s = second;
            new
        } else {
            false
        };
        for (strategy, account) in &mut self.accounts {
            let mut records = Vec::new();
            let result = account
                .advance(&self.market, &event, strategy.spec(), &mut records)
                .and_then(|()| {
                    if !dispatch_signals {
                        return Some(());
                    }
                    dispatch(
                        strategy.as_mut(),
                        account,
                        &self.market,
                        &event,
                        whole_tick,
                        &mut records,
                    )
                });
            if result.is_none() {
                account.stop(&self.market, &mut records);
            }
            output.extend(records.into_iter().map(|record| (strategy.id(), record)));
        }
        if let Event::WindowResolved { window, .. } = event {
            self.market.retire(window);
        }
    }
}

fn dispatch(
    s: &mut dyn Strategy,
    account: &mut Account,
    ctx: &Market,
    event: &Event,
    whole_tick: bool,
    out: &mut Vec<Record>,
) -> Option<()> {
    match *event {
        Event::Book { token, .. } => {
            if let Some(intent) = s.on_book(ctx, token) {
                account.intent(ctx, ctx.for_token(token)?.id, s.spec(), intent, out)?;
            }
        }
        Event::Print(print) => {
            if let Some(intent) = s.on_trade(ctx, &print) {
                account.intent(ctx, ctx.for_token(print.token)?.id, s.spec(), intent, out)?;
            }
        }
        Event::Tick { .. } if whole_tick => {
            for w in ctx.windows() {
                if let Some(intent) = s.on_tick(ctx, w.id) {
                    account.intent(ctx, w.id, s.spec(), intent, out)?;
                }
            }
        }
        Event::WindowResolved { window, .. } => s.on_window_end(ctx, window),
        _ => {}
    }
    Some(())
}
