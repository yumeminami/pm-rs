//! JSON codec for the mock's object, string and unsigned integer fields.
use crate::{Error::BadRequest, Result};
use std::{collections::BTreeMap, iter::Peekable, str::Chars};

pub enum Value {
    Object(BTreeMap<String, Value>),
    String(String),
    Number(String),
    Bool,
    #[cfg(test)]
    Array(Vec<Value>),
}
impl Value {
    pub fn field(&self, key: &str) -> Result<&Self> {
        match self {
            Self::Object(m) => m.get(key).ok_or(BadRequest),
            _ => Err(BadRequest),
        }
    }
    pub fn string(&self) -> Result<&str> {
        match self {
            Self::String(s) => Ok(s),
            _ => Err(BadRequest),
        }
    }
    pub fn number(&self) -> Result<&str> {
        match self {
            Self::Number(s) | Self::String(s) => Ok(s),
            _ => Err(BadRequest),
        }
    }
}
type Input<'a> = Peekable<Chars<'a>>;
fn space(i: &mut Input<'_>) {
    while i
        .next_if(|c| matches!(c, ' ' | '\r' | '\n' | '\t'))
        .is_some()
    {}
}
fn take(i: &mut Input<'_>, c: char) -> Result<()> {
    i.next_if_eq(&c).map(drop).ok_or(BadRequest)
}
fn unit(i: &mut Input<'_>) -> Result<u16> {
    let mut n = 0u16;
    for _ in 0..4 {
        let d = i.next().and_then(|c| c.to_digit(16)).ok_or(BadRequest)?;
        n = (n << 4) | u16::try_from(d).map_err(|_| BadRequest)?;
    }
    Ok(n)
}
fn string(i: &mut Input<'_>) -> Result<String> {
    take(i, '"')?;
    let mut s = String::new();
    loop {
        let c = match i.next().ok_or(BadRequest)? {
            '"' => return Ok(s),
            '\\' => match i.next().ok_or(BadRequest)? {
                c @ ('"' | '\\' | '/') => c,
                'b' => '\x08',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => {
                    let first = unit(i)?;
                    if (0xd800..=0xdbff).contains(&first) {
                        take(i, '\\')?;
                        take(i, 'u')?;
                        char::decode_utf16([first, unit(i)?])
                            .next()
                            .ok_or(BadRequest)?
                            .map_err(|_| BadRequest)?
                    } else {
                        char::from_u32(first.into()).ok_or(BadRequest)?
                    }
                }
                _ => return Err(BadRequest),
            },
            c if c >= ' ' => c,
            _ => return Err(BadRequest),
        };
        s.push(c);
    }
}
fn value(i: &mut Input<'_>, depth: u8) -> Result<Value> {
    space(i);
    match i.peek() {
        #[cfg(test)]
        Some('[') if depth < 8 => {
            i.next();
            space(i);
            let mut items = Vec::new();
            if i.next_if_eq(&']').is_none() {
                loop {
                    items.push(value(i, depth.saturating_add(1))?);
                    space(i);
                    if i.next_if_eq(&']').is_some() {
                        break;
                    }
                    take(i, ',')?;
                }
            }
            Ok(Value::Array(items))
        }
        Some('{') if depth < 8 => {
            i.next();
            space(i);
            let mut m = BTreeMap::new();
            if i.next_if_eq(&'}').is_none() {
                loop {
                    let k = string(i)?;
                    space(i);
                    take(i, ':')?;
                    if m.insert(k, value(i, depth.saturating_add(1))?).is_some() {
                        return Err(BadRequest);
                    }
                    space(i);
                    if i.next_if_eq(&'}').is_some() {
                        break;
                    }
                    take(i, ',')?;
                    space(i);
                }
            }
            Ok(Value::Object(m))
        }
        Some('"') => Ok(Value::String(string(i)?)),
        Some('0'..='9') => {
            let mut s = String::new();
            while let Some(c) = i.next_if(char::is_ascii_digit) {
                s.push(c);
            }
            if s.len() > 1 && s.starts_with('0') {
                return Err(BadRequest);
            }
            Ok(Value::Number(s))
        }
        Some('t' | 'f') => {
            let literal = if i.peek() == Some(&'t') {
                "true"
            } else {
                "false"
            };
            for c in literal.chars() {
                take(i, c)?;
            }
            Ok(Value::Bool)
        }
        _ => Err(BadRequest),
    }
}
#[cfg(test)]
pub fn parse_prefix(input: &str) -> Result<Value> {
    value(&mut input.chars().peekable(), 0)
}
pub fn parse(bytes: &[u8]) -> Result<Value> {
    let mut i = std::str::from_utf8(bytes)
        .map_err(|_| BadRequest)?
        .chars()
        .peekable();
    let result = value(&mut i, 0)?;
    space(&mut i);
    if i.next().is_some() {
        return Err(BadRequest);
    }
    Ok(result)
}
pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
