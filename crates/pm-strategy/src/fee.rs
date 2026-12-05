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
