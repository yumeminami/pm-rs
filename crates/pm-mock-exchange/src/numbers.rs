//! Big-endian ABI words and fixed-point decimal presentation.
use crate::{hash::Word, Error::BadRequest, Result};

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::from("0x");
    out.extend(bytes.iter().map(|b| format!("{b:02x}")));
    out
}

pub fn bytes<const N: usize>(s: &str) -> Result<[u8; N]> {
    let s = s.strip_prefix("0x").ok_or(BadRequest)?;
    if s.len() != N.saturating_mul(2) || !s.is_ascii() {
        return Err(BadRequest);
    }
    let mut out = [0; N];
    for (dest, pair) in out.iter_mut().zip(s.as_bytes().chunks_exact(2)) {
        let pair = std::str::from_utf8(pair).map_err(|_| BadRequest)?;
        if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(BadRequest);
        }
        *dest = u8::from_str_radix(pair, 16).map_err(|_| BadRequest)?;
    }
    Ok(out)
}

pub fn word(s: &str) -> Result<Word> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BadRequest);
    }
    let mut out = [0u8; 32];
    for digit in s.bytes() {
        let mut carry = u16::from(digit.checked_sub(b'0').ok_or(BadRequest)?);
        for byte in out.iter_mut().rev() {
            let value = (u16::from(*byte) * 10)
                .checked_add(carry)
                .ok_or(BadRequest)?;
            let [hi, lo] = value.to_be_bytes();
            *byte = lo;
            carry = u16::from(hi);
        }
        if carry != 0 {
            return Err(BadRequest);
        }
    }
    Ok(out)
}

pub fn decimal(mut value: Word) -> String {
    let mut digits = Vec::new();
    loop {
        let mut carry = 0u8;
        for byte in &mut value {
            let n = u16::from_be_bytes([carry, *byte]);
            let [quotient, _] = (n / 10).to_le_bytes();
            *byte = quotient;
            let [rest, _] = (n % 10).to_le_bytes();
            carry = rest;
        }
        digits.push(char::from(b'0'.saturating_add(carry)));
        if value == [0; 32] {
            break;
        }
    }
    digits.into_iter().rev().collect()
}

pub fn fixed(s: &str) -> String {
    let digits = format!("{s:0>7}");
    let (whole, fraction) = digits.split_at(digits.len().saturating_sub(6));
    format!("{whole}.{fraction}")
}

/// Long division over a 33-byte remainder permits six fractional digits even for uint256::MAX.
pub fn price(numerator: Word, denominator: Word) -> Result<String> {
    if denominator == [0; 32] {
        return Err(BadRequest);
    }
    let mut divisor = [0; 33];
    divisor.split_at_mut(1).1.copy_from_slice(&denominator);
    let mut remainder = [0u8; 33];
    let mut quotient = String::new();
    for digit in decimal(numerator).bytes().chain([b'0'; 6]) {
        let mut carry = digit.checked_sub(b'0').ok_or(BadRequest)?;
        for byte in remainder.iter_mut().rev() {
            let [hi, lo] = ((u16::from(*byte) * 10)
                .checked_add(u16::from(carry))
                .ok_or(BadRequest)?)
            .to_be_bytes();
            *byte = lo;
            carry = hi;
        }
        let mut q = 0u8;
        while remainder >= divisor {
            let mut borrow = false;
            for (byte, d) in remainder.iter_mut().zip(divisor).rev() {
                let (v, b1) = byte.overflowing_sub(d);
                let (v, b2) = v.overflowing_sub(u8::from(borrow));
                *byte = v;
                borrow = b1 || b2;
            }
            q = q.checked_add(1).ok_or(BadRequest)?;
        }
        quotient.push(char::from(b'0'.checked_add(q).ok_or(BadRequest)?));
    }
    Ok(fixed(quotient.trim_start_matches('0')))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(clippy::panic_in_result_fn)]
    fn uint256_limits_and_fractional_prices() -> Result<()> {
        let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        assert_eq!(word(max)?, [255; 32]);
        assert_eq!(decimal([255; 32]), max);
        assert!(word(&format!("{max}0")).is_err());
        assert_eq!(price([255; 32], word("1")?)?, format!("{max}.000000"));
        assert_eq!(price(word("1")?, word("3")?)?, "0.333333");
        assert_eq!(price(word("1")?, [255; 32])?, "0.000000");
        Ok(())
    }
}
