//! Quote the favourite token and request cancellation when the rule has no
//! desired quote. Missing two-sided books cancel. Rejected: always quoting
//! both outcomes or crossing the best ask.
use super::*;

pub struct S019;
impl Strategy for S019 {
    metadata!("S019", Control, Maker, ReportOnly, BOTH);
    fn on_book(&mut self, ctx: &Ctx, token: OutcomeId) -> Option<Intent> {
        self.on_tick(ctx, ctx.for_token(token)?.id)
    }
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        let w = ctx.window(id)?;
        Some(desired(ctx, w).unwrap_or(Intent::CancelQuote { token: w.up }))
    }
}

fn desired(ctx: &Ctx, w: &Window) -> Option<Intent> {
    if !(10..270).contains(&ctx.elapsed(w.id)?) {
        return None;
    }
    let levels = |token| {
        let book = &ctx.book(token)?.1;
        let bid = book.best_bid()?;
        let ask = book.best_ask()?;
        Some((bid, ask, bid.checked_add(ask)?))
    };
    let (ub, ua, um) = levels(w.up)?;
    let (db, da, dm) = levels(w.down)?;
    if um == dm {
        return None;
    }
    let (token, bid, ask) = if um > dm {
        (w.up, ub, ua)
    } else {
        (w.down, db, da)
    };
    let price = if ask.checked_sub(bid)? >= w.tick_pips.checked_mul(2)? {
        bid.checked_add(w.tick_pips)?
    } else {
        bid
    };
    (price >= 1000 && price <= 9000.min(ask.checked_sub(w.tick_pips)?)).then_some(Intent::Quote {
        token,
        price_pips: price,
    })
}
