//! Local r4 Chainlink fair-value model, explicit time/history and unavailable reasons.
//! No feed, clock, database or strategy service is constructed here.
use super::{add, div, math, mul, scaled_mul, sub, Error, Result, SCALE};
use alloc::{collections::BTreeMap, vec::Vec};
const MAX_PRICE: i64 = 10_000_000_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub at_ms: u64,
    pub price_micros: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub probability_ppt: i64,
    pub sigma_ppt: i64,
    pub reference_micros: i64,
    pub spot_micros: i64,
    pub expected_micros: i64,
    pub sd_micros: i64,
    pub remaining_s: u64,
}
fn check(points: &[Point]) -> Result<()> {
    if points.len() > 3600 {
        return Err(Error::HistoryBound);
    }
    if points
        .iter()
        .any(|p| p.at_ms == 0 || !(1..=MAX_PRICE).contains(&p.price_micros))
    {
        return Err(Error::Range);
    }
    Ok(())
}
fn unique(points: &[Point]) -> Vec<Point> {
    let mut map = BTreeMap::new();
    for p in points {
        map.insert(p.at_ms, p.price_micros);
    }
    map.into_iter()
        .map(|(at_ms, price_micros)| Point {
            at_ms,
            price_micros,
        })
        .collect()
}
fn reference(points: &[Point], start: u64) -> Result<i64> {
    let mut best: Option<Point> = None;
    for p in points.iter().filter(|p| p.at_ms <= start) {
        if best.is_none_or(|b| p.at_ms > b.at_ms) {
            best = Some(*p);
        }
    }
    let p = best.ok_or(Error::Reference)?;
    if start.saturating_sub(p.at_ms) > 1000 {
        return Err(Error::Reference);
    }
    Ok(p.price_micros)
}
fn sigma(points: &[Point], now: u64) -> Result<i128> {
    let all = unique(points);
    let pts = all
        .get(all.len().saturating_sub(61)..)
        .ok_or(Error::Range)?;
    if pts.len() < 20 {
        return Err(Error::SigmaSamples);
    }
    let last = pts.last().ok_or(Error::SigmaSamples)?;
    if last.at_ms > now || now.saturating_sub(last.at_ms) > 2500 {
        return Err(Error::SigmaStale);
    }
    let mut steps = Vec::new();
    let mut elapsed = 0i128;
    let mut peak = 0;
    for (a, b) in pts.iter().zip(pts.iter().skip(1)) {
        let dt = b.at_ms.checked_sub(a.at_ms).ok_or(Error::SigmaGap)?;
        if !(1..=2500).contains(&dt) {
            return Err(Error::SigmaGap);
        }
        let ret = math::ln_ratio(b.price_micros, a.price_micros)?;
        elapsed = add(elapsed, i128::from(dt))?;
        peak = peak.max(ret.checked_abs().ok_or(Error::Overflow)?);
        steps.push((i128::from(dt), ret));
    }
    let mut divisor = 1;
    while div(peak, divisor)? > 100_000_000_000_000 {
        divisor = mul(divisor, 10)?;
    }
    let mut returns = 0;
    for (_, ret) in &mut steps {
        *ret = div(*ret, divisor)?;
        returns = add(returns, *ret)?;
    }
    let drift = div(mul(returns, 1000)?, elapsed)?;
    let mut variance = 0;
    for (dt, ret) in steps {
        let delta = sub(ret, div(mul(drift, dt)?, 1000)?)?;
        variance = add(variance, mul(delta, delta)?)?;
    }
    mul(math::sqrt(div(mul(variance, 1000)?, elapsed)?)?, divisor)
}
fn integral(points: &[Point], start: u64, end: u64) -> Result<i128> {
    if end == start {
        return Ok(0);
    }
    if end < start {
        return Err(Error::IntegralCoverage);
    }
    let pts = unique(points);
    let initial = pts
        .iter()
        .rev()
        .find(|p| p.at_ms <= start)
        .copied()
        .ok_or(Error::IntegralCoverage)?;
    if start.saturating_sub(initial.at_ms) > 2500 {
        return Err(Error::IntegralCoverage);
    }
    let mut previous = initial;
    let mut total = 0;
    for next in pts
        .into_iter()
        .filter(|p| p.at_ms > start && p.at_ms <= end)
        .chain(core::iter::once(Point {
            at_ms: end,
            price_micros: 1,
        }))
    {
        let dt = next
            .at_ms
            .checked_sub(previous.at_ms)
            .ok_or(Error::IntegralCoverage)?;
        if dt > 2500 {
            return Err(Error::IntegralCoverage);
        }
        let width = next
            .at_ms
            .checked_sub(previous.at_ms.max(start))
            .ok_or(Error::IntegralCoverage)?;
        total = add(
            total,
            mul(i128::from(previous.price_micros), i128::from(width))?,
        )?;
        previous = next;
    }
    Ok(total)
}
fn narrow(value: i128) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Overflow)
}
pub fn fair_value(
    spot_history: &[Point],
    twap_history: &[Point],
    start_s: u64,
    duration_s: u64,
    now_ms: u64,
) -> Result<Model> {
    check(spot_history)?;
    check(twap_history)?;
    if duration_s != 300 || now_ms / 1000 < start_s {
        return Err(Error::Range);
    }
    let start = start_s.checked_mul(1000).ok_or(Error::Overflow)?;
    let reference = reference(twap_history, start)?;
    let spot = *spot_history.last().ok_or(Error::Spot)?;
    if spot.at_ms > now_ms || now_ms.saturating_sub(spot.at_ms) >= 15_000 {
        return Err(Error::Spot);
    }
    let sigma = sigma(spot_history, now_ms)?;
    if sigma <= 0 {
        return Err(Error::ZeroVolatility);
    }
    let end = start_s.checked_add(duration_s).ok_or(Error::Overflow)?;
    let remaining = end.saturating_sub(now_ms / 1000);
    let r = i128::from(remaining);
    let (expected, variance) = if remaining >= 60 {
        (
            mul(i128::from(spot.price_micros), SCALE)?,
            sub(mul(r, SCALE)?, 39_500_000_000_000)?.max(100_000_000_000),
        )
    } else {
        let t0 = end
            .checked_sub(60)
            .and_then(|v| v.checked_mul(1000))
            .ok_or(Error::Overflow)?;
        let at = (now_ms / 1000).checked_mul(1000).ok_or(Error::Overflow)?;
        let locked = integral(spot_history, t0, at)?;
        let expected = div(
            mul(
                add(locked, mul(mul(i128::from(spot.price_micros), r)?, 1000)?)?,
                SCALE,
            )?,
            60_000,
        )?;
        let variance = div(mul(mul(mul(r, r)?, r)?, SCALE)?, 10_800)?.max(10_000_000_000);
        (expected, variance)
    };
    // Divide the large product in quotient/remainder form. Rounding the small
    // volatility factor first would amplify its lost digits by the spot price.
    let sigma_spot = mul(sigma, i128::from(spot.price_micros))?;
    let root = math::sqrt(mul(variance, SCALE)?)?;
    let sd = add(
        mul(div(sigma_spot, SCALE)?, root)?,
        div(
            mul(sigma_spot.checked_rem(SCALE).ok_or(Error::Overflow)?, root)?,
            SCALE,
        )?,
    )?;
    if sd <= 0 {
        return Err(Error::ZeroVolatility);
    }
    let z = math::z_ratio(
        mul(
            sub(expected, mul(i128::from(reference), SCALE)?)?,
            math::LOG_SCALE / SCALE,
        )?,
        sd,
    )?;
    Ok(Model {
        probability_ppt: narrow(math::cdf(z)?)?,
        sigma_ppt: narrow(div(sigma, math::LOG_SCALE / SCALE)?)?,
        reference_micros: reference,
        spot_micros: spot.price_micros,
        expected_micros: narrow(div(expected, SCALE)?)?,
        sd_micros: narrow(div(sd, math::LOG_SCALE)?)?,
        remaining_s: remaining,
    })
}
/// Source shrink uses the Up midpoint. `shrink_ppt` is an explicit effective parameter.
pub fn shrink(model_ppt: i64, bid_pips: u32, ask_pips: u32, shrink_ppt: i64) -> Result<i64> {
    let p = i128::from(model_ppt);
    let shrink = i128::from(shrink_ppt);
    if !(0..=SCALE).contains(&p)
        || !(0..=SCALE).contains(&shrink)
        || bid_pips == 0
        || ask_pips >= 10000
        || bid_pips >= ask_pips
    {
        return Err(Error::Range);
    }
    let mid = div(
        mul(add(i128::from(bid_pips), i128::from(ask_pips))?, SCALE)?,
        20_000,
    )?;
    narrow(add(
        scaled_mul(sub(SCALE, shrink)?, p)?,
        scaled_mul(shrink, mid)?,
    )?)
}
