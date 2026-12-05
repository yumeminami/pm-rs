//! Detect a volatility-scaled breakout from the first minute's spot range.
//! Require all 60 observations before using the range. Rejected: extrapolating
//! missing extrema.
use super::*;

pub struct S014 {
    pub k_ppm: u32,
}
impl Default for S014 {
    fn default() -> Self {
        Self { k_ppm: 1_000_000 }
    }
}
impl Strategy for S014 {
    metadata!("S014", Paper, Take, Enforce, BOTH);
    fn on_tick(&mut self, ctx: &Ctx, id: WindowId) -> Option<Intent> {
        if !(90..=180).contains(&ctx.elapsed(id)?) {
            return None;
        }
        let w = ctx.window(id)?;
        let (low, high) = first_minute(ctx, w)?;
        let spot = ctx.latest_spot(id.asset)?;
        let (up, boundary) = if spot > high {
            (true, high)
        } else if spot < low {
            (false, low)
        } else {
            return None;
        };
        if !threshold(
            ln_ratio(spot, boundary)?,
            sigma_scaled(ctx, id.asset, 60)?,
            self.k_ppm,
        )? {
            return None;
        }
        take_side(ctx, w, up, z(ctx, w)?, 9999)
    }
}

fn first_minute(ctx: &Ctx, w: &Window) -> Option<(i64, i64)> {
    let start = w.time_ms(0)?;
    let end = w.time_ms(60)?;
    let (mut low, mut high, mut count) = (i64::MAX, 0, 0_u64);
    for &(at, price) in ctx
        .spot_history(w.id.asset)
        .filter(|(at, _)| *at >= start && *at < end)
    {
        let seconds = at.checked_sub(start)?.checked_div(1000)?;
        if seconds != count {
            return None;
        }
        low = low.min(price);
        high = high.max(price);
        count = count.checked_add(1)?;
    }
    (count == 60).then_some((low, high))
}
