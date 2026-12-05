//! Drive account-local transitions in sorted strategy order. A failed
//! transition stops its account and preserves processing for the rest.
//! Rejected: concurrent processing with scheduler-dependent journal order.
use crate::{
    account::{Account, AccountVariant, Record},
    event::*,
    market::Market,
    strategy::*,
};
use alloc::{boxed::Box, vec::Vec};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShadowFlags {
    pub l500: bool,
    pub l2000: bool,
    pub depth50: bool,
    pub maker_optimistic: bool,
    pub maker_queue150: bool,
    pub maker_l2000: bool,
}

pub struct Pack {
    market: Market,
    accounts: Vec<(Box<dyn Strategy>, Account)>,
    last_tick_s: Option<u64>,
}

impl Pack {
    pub fn new(mut accounts: Vec<(Box<dyn Strategy>, Account)>) -> Option<Self> {
        accounts.sort_by_key(|(strategy, account)| (strategy.id(), account.variant));
        let mut prior = None;
        for (strategy, account) in &accounts {
            if strategy.id() != account.id() || prior == Some((strategy.id(), account.variant)) {
                return None;
            }
            prior = Some((strategy.id(), account.variant));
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

    /// Construct fresh, independent strategy instances from the same typed card.
    pub fn with_shadows<F>(
        configs: Vec<(F, Account)>,
        flags: ShadowFlags,
        max_accounts: usize,
    ) -> Option<Self>
    where
        F: Fn() -> Box<dyn Strategy>,
    {
        Self::try_with_shadows(
            configs
                .into_iter()
                .map(|(build, account)| (move || Some(build()), account)),
            flags,
            max_accounts,
        )
    }

    /// Construct a pack only if every enabled variant can be built.
    pub fn try_with_shadows<F>(
        configs: impl IntoIterator<Item = (F, Account)>,
        flags: ShadowFlags,
        max_accounts: usize,
    ) -> Option<Self>
    where
        F: Fn() -> Option<Box<dyn Strategy>>,
    {
        use AccountVariant::*;
        let mut accounts = Vec::new();
        for (build, account) in configs {
            if account.variant != Primary {
                return None;
            }
            let strategy = build()?;
            let flags = if strategy.spec().style == Style::Maker {
                [
                    (flags.maker_optimistic, MakerS1Optimistic),
                    (flags.maker_queue150, MakerS2Queue150),
                    (flags.maker_l2000, MakerS3L2000),
                ]
            } else {
                [
                    (flags.l500, L500),
                    (flags.l2000, L2000),
                    (flags.depth50, Depth50),
                ]
            };
            for (enabled, variant) in flags {
                if enabled {
                    if accounts.len() >= max_accounts.min(128) {
                        return None;
                    }
                    accounts.push((build()?, account.shadow(variant)?));
                }
            }
            if accounts.len() >= max_accounts.min(128) {
                return None;
            }
            accounts.push((strategy, account));
        }
        Self::new(accounts)
    }

    /// Remove every variant of an unavailable strategy.
    pub fn remove_strategy(&mut self, id: StrategyId) {
        self.accounts.retain(|(_, account)| account.id() != id);
    }

    /// Access account state for durable replay and restart handling.
    pub fn accounts_mut(&mut self) -> impl Iterator<Item = &mut Account> {
        self.accounts.iter_mut().map(|(_, account)| account)
    }

    pub fn market(&self) -> &Market {
        &self.market
    }
    pub fn accounts(&self) -> impl Iterator<Item = (&dyn Strategy, &Account)> {
        self.accounts.iter().map(|(s, a)| (s.as_ref(), a))
    }

    /// Refresh verified registration for all variants of a strategy.
    pub fn set_registration(&mut self, id: StrategyId, registration: Option<crate::Registration>) {
        for (_, account) in self
            .accounts
            .iter_mut()
            .filter(|(_, account)| account.id() == id)
        {
            account.set_registration(registration);
        }
    }

    /// Ticks close their receipt timestamp after book and print inputs at that time.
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
            let second = at_ms / 1000;
            let new = at_ms.is_multiple_of(1000) && self.last_tick_s != Some(second);
            if new {
                self.last_tick_s = Some(second);
            }
            new
        } else {
            false
        };
        for (strategy, account) in &mut self.accounts {
            let mut records = Vec::new();
            let result = account
                .advance(
                    &self.market,
                    &event,
                    strategy.spec(),
                    dispatch_signals && matches!(event, Event::Tick { .. }),
                    &mut records,
                )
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
            let result = result.and_then(|()| {
                if whole_tick {
                    account.audit_registration(&self.market, strategy.spec(), &mut records)?;
                }
                Some(())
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
    if matches!(
        account.status(),
        crate::account::Status::Stopped { .. } | crate::account::Status::InvalidBug
    ) {
        return Some(());
    }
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
