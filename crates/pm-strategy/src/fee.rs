//! Compute per-level debits and gate values using checked integer arithmetic.
//! Round each debit upward and reject invalid prices or overflow. Rejected:
//! rounding a combined debit across multiple levels.
pub const PPM: i64 = 1_000_000;
pub const GATE_PPM: i64 = 50_000;

fn numerator(rate: u32, pips: u32) -> Option<u128> {
    u128::from(rate)
        .checked_mul(u128::from(pips))?
        .checked_mul(u128::from(10_000_u32.checked_sub(pips)?))
}

pub fn cost(shares: i64, pips: u32) -> Option<i64> {
    if pips > 10_000 {
        return None;
    }
    let value = u128::try_from(shares).ok()?.checked_mul(u128::from(pips))?;
    i64::try_from(value.div_ceil(10_000)).ok()
}

pub fn fee(shares: i64, rate: u32, pips: u32) -> Option<i64> {
    let value = u128::try_from(shares)
        .ok()?
        .checked_mul(numerator(rate, pips)?)?;
    i64::try_from(value.div_ceil(100_000_000_000_000)).ok()
}

pub fn edge(model_ppm: u32, rate: u32, pips: u32) -> Option<i64> {
    if model_ppm > 1_000_000 {
        return None;
    }
    let paid = i128::from(pips).checked_mul(100)?;
    let half = i128::from(model_ppm)
        .checked_sub(paid)?
        .checked_mul(50_000_000)?;
    let raw = half.checked_sub(i128::try_from(numerator(rate, pips)?).ok()?)?;
    let quotient = raw.checked_div(100_000_000)?;
    let fraction = raw.checked_rem(100_000_000)?;
    i64::try_from(quotient.checked_sub(i128::from(fraction < 0))?).ok()
}

pub(crate) fn pair_edge(up: u32, down: u32, rate: u32) -> Option<i64> {
    let total_price = i64::from(up.checked_add(down)?).checked_mul(100)?;
    let fees = numerator(rate, up)?
        .checked_add(numerator(rate, down)?)?
        .div_ceil(100_000_000);
    PPM.checked_sub(total_price)?
        .checked_sub(i64::try_from(fees).ok()?)
}

/// Midpoint-anchored edge at a fractional average price expressed in ppm.
pub fn mid_edge(model: u32, mid: u32, rate: u32, paid_ppm: u32) -> Option<i64> {
    if model > 1_000_000 || mid > 1_000_000 || paid_ppm > 1_000_000 || rate > 1_000_000 {
        return None;
    }
    let paid = i128::from(paid_ppm);
    let fees = i128::from(rate)
        .checked_mul(paid)?
        .checked_mul(1_000_000_i128.checked_sub(paid)?)?;
    let raw = i128::from(model)
        .checked_add(i128::from(mid))?
        .checked_sub(paid.checked_mul(2)?)?
        .checked_mul(500_000_000_000)?
        .checked_sub(fees)?;
    i64::try_from(raw.checked_div_euclid(1_000_000_000_000)?).ok()
}

/// Return zero when the gate admits no positive tick.
pub fn max_ask(model: u32, mid: u32, rate: u32, tick: u32) -> Option<u32> {
    let mut lo = 0_u32;
    let mut hi = 9999_u32.checked_div(tick)?;
    while lo < hi {
        let test = lo.midpoint(hi).checked_add(1)?;
        let paid = test.checked_mul(tick)?.checked_mul(100)?;
        if mid_edge(model, mid, rate, paid)? >= GATE_PPM {
            lo = test;
        } else {
            hi = test.checked_sub(1)?;
        }
    }
    lo.checked_mul(tick)
}

/// Paid-price-anchored comparison for journal evidence.
pub(crate) fn paid_edge(model: u32, rate: u32, paid_ppm: u32) -> Option<i64> {
    mid_edge(model, paid_ppm, rate, paid_ppm)
}
