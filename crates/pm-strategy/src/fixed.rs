//! Supply deterministic ppb logarithms and ppm normal probabilities. Reject
//! invalid log inputs and clamp the CDF tails. Rejected: runtime real arithmetic.
use crate::phi_table;

pub fn isqrt(n: u128) -> u128 {
    let mut lo = 0_u128;
    let mut hi = u128::from(u64::MAX);
    while lo < hi {
        let mid = lo.midpoint(hi).saturating_add(1);
        if mid <= n.checked_div(mid).unwrap_or_default() {
            lo = mid;
        } else {
            hi = mid.saturating_sub(1);
        }
    }
    lo
}

pub fn ln_ratio(n: i64, d: i64) -> Option<i64> {
    if n <= 0 || d <= 0 {
        return None;
    }
    const SCALE: i128 = 1_000_000_000_000_000_000;
    let delta = i128::from(n).checked_sub(i128::from(d))?;
    if delta.checked_abs()?.checked_mul(20)? >= i128::from(d) {
        return None;
    }
    let y = delta
        .checked_mul(SCALE)?
        .checked_div(i128::from(n).checked_add(i128::from(d))?)?;
    let y2 = y.checked_mul(y)?.checked_div(SCALE)?;
    let mut term = y;
    let mut sum = y;
    for odd in [3, 5, 7, 9, 11] {
        term = term.checked_mul(y2)?.checked_div(SCALE)?;
        sum = sum.checked_add(term.checked_div(odd)?)?;
    }
    let doubled = sum.checked_mul(2)?;
    let rounded = if doubled < 0 {
        doubled.checked_sub(500_000_000)?
    } else {
        doubled.checked_add(500_000_000)?
    };
    i64::try_from(rounded.checked_div(1_000_000_000)?).ok()
}

pub fn phi(z_ppm: i64) -> u32 {
    let magnitude = z_ppm.unsigned_abs().min(4_000_000);
    let p = interpolate(magnitude).unwrap_or(999_968);
    if z_ppm < 0 {
        1_000_000_u32.saturating_sub(p)
    } else {
        p
    }
}

fn interpolate(z: u64) -> Option<u32> {
    let index = usize::try_from(z.checked_div(10_000)?).ok()?;
    let low = *phi_table::PHI.get(index)?;
    let high = phi_table::PHI
        .get(index.checked_add(1)?)
        .copied()
        .unwrap_or(low);
    let fraction = u32::try_from(z.checked_rem(10_000)?).ok()?;
    low.checked_add(
        high.checked_sub(low)?
            .checked_mul(fraction)?
            .checked_add(5000)?
            .checked_div(10_000)?,
    )
}

/// Exponential multiplier in ppb, for arguments within 5% of zero.
pub fn exp_ppb(x: i64) -> Option<i64> {
    if x.unsigned_abs() > 50_000_000 {
        return None;
    }
    let mut term = 1_000_000_000_000_000_000_i128;
    let mut sum = term;
    for n in 1..=9 {
        term = term
            .checked_mul(i128::from(x))?
            .checked_div(1_000_000_000_i128.checked_mul(n)?)?;
        sum = sum.checked_add(term)?;
    }
    i64::try_from(sum.checked_add(500_000_000)?.checked_div(1_000_000_000)?).ok()
}
