//! Decimal strings carry exact integer units across the crate boundary.
//! Parsing checks scale and range. Formatting stages digits on the stack so a
//! short destination stays intact. Binary floating point would lose precision.

use crate::{InstrumentId, Micros, Price, Qty, TypesError};
use TypesError::{BufferTooSmall, Format, Overflow, Precision};

fn digit(byte: u8) -> Result<u8, TypesError> {
    byte.checked_sub(b'0').filter(|d| *d < 10).ok_or(Format)
}

fn parse_fixed(input: &str, scale: u8) -> Result<u64, TypesError> {
    if !input.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return Err(Format);
    }
    let mut value = 0u64;
    let mut fraction = false;
    let mut remaining = scale;
    for byte in input.bytes() {
        if byte == b'.' && !fraction {
            fraction = true;
            continue;
        }
        let d = digit(byte)?;
        if fraction && remaining == 0 {
            if d != 0 {
                return Err(Precision);
            }
            continue;
        }
        if fraction {
            remaining = remaining.saturating_sub(1);
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(d)))
            .ok_or(Overflow)?;
    }
    for _ in 0..remaining {
        value = value.checked_mul(10).ok_or(Overflow)?;
    }
    Ok(value)
}

// Digits arrive least significant first. Copy only after checking the length.
fn finish<'a>(reversed: &[u8], len: usize, buf: &'a mut [u8]) -> Result<&'a str, TypesError> {
    let digits = reversed.get(..len).ok_or(Overflow)?;
    let out = buf.get_mut(..len).ok_or(BufferTooSmall)?;
    for (slot, byte) in out.iter_mut().zip(digits.iter().rev()) {
        *slot = *byte;
    }
    core::str::from_utf8(out).map_err(|_| Format)
}

fn write_fixed(mut value: u64, mut scale: u8, buf: &mut [u8]) -> Result<&str, TypesError> {
    while scale > 0 && value.is_multiple_of(10) {
        value /= 10;
        scale = scale.saturating_sub(1);
    }
    let mut reversed = [0; 21];
    let mut slots = reversed.iter_mut();
    loop {
        *slots.next().ok_or(Overflow)? =
            b'0'.wrapping_add(u8::try_from(value % 10).map_err(|_| Overflow)?);
        value /= 10;
        if scale > 0 {
            scale = scale.saturating_sub(1);
            if scale == 0 {
                *slots.next().ok_or(Overflow)? = b'.';
            }
        } else if value == 0 {
            break;
        }
    }
    let len = 21usize.saturating_sub(slots.len());
    finish(&reversed, len, buf)
}

impl Price {
    pub fn from_decimal_str(input: &str) -> Result<Self, TypesError> {
        Self(u32::try_from(parse_fixed(input, 4)?).map_err(|_| Overflow)?).validate()
    }
    /// Eleven bytes accommodate every price.
    pub fn write_decimal(self, buf: &mut [u8]) -> Result<&str, TypesError> {
        write_fixed(u64::from(self.pips()), 4, buf)
    }
}
impl Qty {
    pub fn from_decimal_str(input: &str) -> Result<Self, TypesError> {
        Self::new(i64::try_from(parse_fixed(input, 6)?).map_err(|_| Overflow)?)
    }
    /// Twenty bytes accommodate every size.
    pub fn write_decimal(self, buf: &mut [u8]) -> Result<&str, TypesError> {
        write_fixed(self.micros().unsigned_abs(), 6, buf)
    }
}
impl Micros {
    pub fn from_decimal_str(input: &str) -> Result<Self, TypesError> {
        Ok(Self::new(
            i64::try_from(parse_fixed(input, 6)?).map_err(|_| Overflow)?,
        ))
    }
}
impl InstrumentId {
    pub fn new(bytes: [u8; 32]) -> Result<Self, TypesError> {
        if bytes == [0; 32] {
            return Err(TypesError::Zero);
        }
        Ok(Self(bytes))
    }
    pub fn from_decimal_str(input: &str) -> Result<Self, TypesError> {
        if input.is_empty() {
            return Err(Format);
        }
        let mut bytes = [0u8; 32];
        for byte in input.bytes() {
            let mut carry = u16::from(digit(byte)?);
            for limb in bytes.iter_mut().rev() {
                // At most 255 * 10 + 9 fits in a u16.
                let product = u16::from(*limb).wrapping_mul(10).wrapping_add(carry);
                let [low, high] = product.to_le_bytes();
                *limb = low;
                carry = u16::from(high);
            }
            if carry != 0 {
                return Err(Overflow);
            }
        }
        Self::new(bytes)
    }
    /// Seventy-eight bytes accommodate every instrument.
    pub fn write_decimal(self, buf: &mut [u8]) -> Result<&str, TypesError> {
        let mut bytes = self.bytes();
        let mut reversed = [0; 78];
        let mut slots = reversed.iter_mut();
        while bytes != [0; 32] {
            let mut remainder = 0u8;
            for limb in &mut bytes {
                let dividend = u16::from_be_bytes([remainder, *limb]);
                *limb = u8::try_from(dividend / 10).map_err(|_| Overflow)?;
                remainder = u8::try_from(dividend % 10).map_err(|_| Overflow)?;
            }
            *slots.next().ok_or(Overflow)? = b'0'.wrapping_add(remainder);
        }
        let len = 78usize.saturating_sub(slots.len());
        finish(&reversed, len, buf)
    }
}
