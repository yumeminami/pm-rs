//! Bounded integer reference numerics. No optimization or binary-float parity claim.
//! Error is measured against the pinned Python functions; see STRATEGY_PORT.md.
use super::{add, div, mul, scaled_mul, sub, Error, Result, SCALE};
pub(super) const LOG_SCALE: i128 = 10_000_000_000_000_000_000;
pub(super) fn sqrt(value: i128) -> Result<i128> {
    let n = u128::try_from(value).map_err(|_| Error::Range)?;
    i128::try_from(n.isqrt()).map_err(|_| Error::Overflow)
}
pub(super) fn ln_ratio(numerator: i64, denominator: i64) -> Result<i128> {
    if numerator <= 0 || denominator <= 0 {
        return Err(Error::Range);
    }
    let negative = numerator < denominator;
    let n = i128::from(numerator.max(denominator));
    let mut d = i128::from(numerator.min(denominator));
    let mut shift = 0i128;
    while n >= mul(d, 2)? {
        d = mul(d, 2)?;
        shift = add(shift, 1)?;
    }
    // Use the small difference directly; subtracting log(2) would erase tiny returns.
    let numerator = mul(sub(n, d)?, LOG_SCALE)?;
    let mut u = div(numerator, d)?;
    if mul(numerator.checked_rem(d).ok_or(Error::Overflow)?, 2)? >= d {
        u = add(u, 1)?;
    }
    let log = if u <= LOG_SCALE / 8 {
        let mut power = u;
        let mut sum = 0;
        for k in 1..=32i128 {
            let term = div(power, k)?;
            sum = if k % 2 == 1 {
                add(sum, term)?
            } else {
                sub(sum, term)?
            };
            power = div(mul(power, u)?, LOG_SCALE)?;
        }
        sum
    } else {
        // n/d in [1,2); z=(n-d)/(n+d) is in [0,1/3).
        let z = div(mul(sub(n, d)?, LOG_SCALE)?, add(n, d)?)?;
        let z2 = div(mul(z, z)?, LOG_SCALE)?;
        let mut power = z;
        let mut sum = z;
        for k in 1..=24i128 {
            power = div(mul(power, z2)?, LOG_SCALE)?;
            sum = add(sum, div(power, add(mul(k, 2)?, 1)?)?)?;
        }
        mul(sum, 2)?
    };
    let log = add(log, mul(shift, 6_931_471_805_599_453_094)?)?;
    if negative {
        sub(0, log)
    } else {
        Ok(log)
    }
}
/// CDF only needs [-8,8]. Emit 12 digits without numerator * 10^12 overflow.
pub(super) fn z_ratio(numerator: i128, denominator: i128) -> Result<i128> {
    if denominator <= 0 {
        return Err(Error::Range);
    }
    let abs = numerator.checked_abs().ok_or(Error::Overflow)?;
    let mut value = div(abs, denominator)?;
    if value >= 8 {
        return Ok(if numerator < 0 { -8 * SCALE } else { 8 * SCALE });
    }
    let mut rem = abs.checked_rem(denominator).ok_or(Error::Overflow)?;
    for _ in 0..12 {
        rem = mul(rem, 10)?;
        value = add(mul(value, 10)?, div(rem, denominator)?)?;
        rem = rem.checked_rem(denominator).ok_or(Error::Overflow)?;
    }
    if numerator < 0 {
        sub(0, value)
    } else {
        Ok(value)
    }
}
fn exp_negative(mut x: i128) -> Result<i128> {
    if !(0..=32_000_000_000_000).contains(&x) {
        return Err(Error::Range);
    }
    let mut squares = 0u32;
    while x > SCALE / 2 {
        x = div(x, 2)?;
        squares = squares.checked_add(1).ok_or(Error::Overflow)?;
    }
    let mut term = SCALE;
    let mut sum = SCALE;
    for k in 1..=24i128 {
        term = div(
            scaled_mul(term, x)?.checked_neg().ok_or(Error::Overflow)?,
            k,
        )?;
        sum = add(sum, term)?;
    }
    for _ in 0..squares {
        sum = scaled_mul(sum, sum)?;
    }
    Ok(sum)
}
pub(super) fn cdf(z: i128) -> Result<i128> {
    if z <= -8 * SCALE {
        return Ok(0);
    }
    if z >= 8 * SCALE {
        return Ok(SCALE);
    }
    if z == 0 {
        return Ok(SCALE / 2);
    }
    let x = z.checked_abs().ok_or(Error::Overflow)?;
    // Even n >= x / 0.01. At most 800 intervals / 801 evaluations.
    let count = div(add(x, 9_999_999_999)?, 10_000_000_000)?.max(2);
    let count = add(count, count % 2)?;
    let mut sum = 0;
    for i in 0..=count {
        let t = div(mul(x, i)?, count)?;
        let y = exp_negative(div(scaled_mul(t, t)?, 2)?)?;
        let weight = if i == 0 || i == count {
            1
        } else if i % 2 == 0 {
            2
        } else {
            4
        };
        sum = add(sum, mul(weight, y)?)?;
    }
    let integral = div(mul(x, sum)?, mul(mul(count, 3)?, SCALE)?)?;
    let area = scaled_mul(integral, 398_942_280_401)?;
    Ok((if z > 0 {
        add(SCALE / 2, area)?
    } else {
        sub(SCALE / 2, area)?
    })
    .clamp(0, SCALE))
}
