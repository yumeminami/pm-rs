//! P10 checks routing and signed economics before issuing a Pending. Walk skipped
//! values as JSON too, so nested keys and malformed suffixes cannot pass.
use crate::JournalError::{self, MalformedRequest};
use pm_types::{InstrumentId, Micros, OrderType, Side};
use std::collections::BTreeSet;
use std::str::Chars;

type Result<T> = std::result::Result<T, JournalError>;

pub(crate) fn check(
    bytes: &[u8],
    kind: OrderType,
    seconds: u64,
    side: Side,
    amounts: (Micros, Micros),
    instrument: InstrumentId,
    signature_sha256: &[u8; 32],
) -> Result<()> {
    let mut json = Json(
        std::str::from_utf8(bytes)
            .map_err(|_| MalformedRequest)?
            .chars(),
    );
    let expected = match kind {
        OrderType::Fok => "FOK",
        OrderType::Fak => "FAK",
        OrderType::Gtd => "GTD",
        OrderType::Gtc => "GTC",
    };
    let (mut seen_type, mut seen_order) = (false, false);
    json.object(|json, key| match key.as_str() {
        "orderType" if !seen_type => {
            seen_type = true;
            require(json.string()? == expected)
        }
        "order" if !seen_order => {
            seen_order = true;
            let fields = [
                "expiration",
                "side",
                "signatureType",
                "makerAmount",
                "takerAmount",
                "tokenId",
                "signature",
            ];
            let mut seen = BTreeSet::new();
            let (mut signature_type, mut signature_len) = (None, None);
            json.object(|json, key| {
                let result = match key.as_str() {
                    "expiration" => require(json.string()? == seconds.to_string()),
                    "side" => require(
                        json.string()?
                            == match side {
                                Side::Buy => "BUY",
                                Side::Sell => "SELL",
                            },
                    ),
                    "signatureType" => {
                        signature_type = Some(if json.eat('0') {
                            0
                        } else {
                            require(json.eat('3'))?;
                            3
                        });
                        Ok(())
                    }
                    "makerAmount" => require(json.string()? == amounts.0.micros().to_string()),
                    "takerAmount" => require(json.string()? == amounts.1.micros().to_string()),
                    "tokenId" => require(
                        InstrumentId::from_decimal_str(&json.string()?)
                            .map_err(|_| MalformedRequest)?
                            == instrument,
                    ),
                    "signature" => {
                        let signature = json.string()?;
                        let bytes = crate::records::unhex(
                            signature.strip_prefix("0x").ok_or(MalformedRequest)?,
                        )?;
                        signature_len = Some(bytes.len());
                        require(&pm_codec::sha256(&bytes) == signature_sha256)
                    }
                    _ if fields.iter().any(|k| key.eq_ignore_ascii_case(k)) => {
                        Err(MalformedRequest)
                    }
                    _ => json.skip(0, true),
                };
                require(seen.insert(key))?;
                result
            })?;
            require(fields.iter().all(|k| seen.contains(*k)))?;
            // See ENGINE_SLICE, Persisted account identity and signing. V2's
            // canonical wrapper is 65 + 32 + 32 + 186 + 2 bytes. Verification
            // of its contents stays in pm-sign, outside journal I/O. The
            // 480-byte session envelope is described in Session-key signing;
            // its role is checked at the typed transport edge, not inferred here.
            require(matches!(
                (signature_type, signature_len),
                (Some(0), Some(65)) | (Some(3), Some(317 | 480))
            ))
        }
        key if key.eq_ignore_ascii_case("orderType") || key.eq_ignore_ascii_case("order") => {
            Err(MalformedRequest)
        }
        _ => json.skip(0, false),
    })?;
    json.space();
    require(seen_type && seen_order && json.peek().is_none())
}

fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(MalformedRequest)
    }
}

struct Json<'a>(Chars<'a>);
impl Json<'_> {
    fn peek(&self) -> Option<char> {
        self.0.clone().next()
    }
    fn eat(&mut self, ch: char) -> bool {
        if self.peek() == Some(ch) {
            self.0.next();
            true
        } else {
            false
        }
    }
    fn space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.0.next();
        }
    }
    fn unit(&mut self) -> Result<u16> {
        let mut value = 0u16;
        for _ in 0..4 {
            let digit = self
                .0
                .next()
                .and_then(|c| c.to_digit(16))
                .ok_or(MalformedRequest)?;
            value = value.wrapping_mul(16) | u16::try_from(digit).map_err(|_| MalformedRequest)?;
        }
        Ok(value)
    }
    fn string(&mut self) -> Result<String> {
        require(self.eat('"'))?;
        let mut value = String::new();
        loop {
            value.push(match self.0.next().ok_or(MalformedRequest)? {
                '"' => return Ok(value),
                '\\' => match self.0.next().ok_or(MalformedRequest)? {
                    c @ ('"' | '\\' | '/') => c,
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => {
                        let first = self.unit()?;
                        let second = if (0xd800..=0xdbff).contains(&first) {
                            require(self.eat('\\') && self.eat('u'))?;
                            Some(self.unit()?)
                        } else {
                            None
                        };
                        char::decode_utf16(Some(first).into_iter().chain(second))
                            .next()
                            .ok_or(MalformedRequest)?
                            .map_err(|_| MalformedRequest)?
                    }
                    _ => return Err(MalformedRequest),
                },
                c if c >= ' ' => c,
                _ => return Err(MalformedRequest),
            });
        }
    }
    fn object(&mut self, mut field: impl FnMut(&mut Self, String) -> Result<()>) -> Result<()> {
        self.space();
        require(self.eat('{'))?;
        self.space();
        if self.eat('}') {
            return Ok(());
        }
        loop {
            let key = self.string()?;
            self.space();
            require(self.eat(':'))?;
            self.space();
            field(self, key)?;
            self.space();
            if self.eat('}') {
                return Ok(());
            }
            require(self.eat(','))?;
            self.space();
        }
    }
    fn digits(&mut self) -> Result<()> {
        require(matches!(self.peek(), Some('0'..='9')))?;
        while matches!(self.peek(), Some('0'..='9')) {
            self.0.next();
        }
        Ok(())
    }
    fn number(&mut self) -> Result<()> {
        self.eat('-');
        if !self.eat('0') {
            self.digits()?;
        }
        if self.eat('.') {
            self.digits()?;
        }
        if self.eat('e') || self.eat('E') {
            if !self.eat('+') {
                self.eat('-');
            }
            self.digits()?;
        }
        Ok(())
    }
    fn skip(&mut self, depth: u8, in_order: bool) -> Result<()> {
        require(depth < 64)?;
        let next = depth.saturating_add(1);
        match self.peek() {
            Some('{') => {
                let mut keys = BTreeSet::new();
                self.object(|json, key| {
                    require(!in_order || keys.insert(key))?;
                    json.skip(next, in_order)
                })
            }
            Some('[') => {
                self.0.next();
                self.space();
                if self.eat(']') {
                    return Ok(());
                }
                loop {
                    self.skip(next, in_order)?;
                    self.space();
                    if self.eat(']') {
                        return Ok(());
                    }
                    require(self.eat(','))?;
                    self.space();
                }
            }
            Some('"') => self.string().map(drop),
            Some('-' | '0'..='9') => self.number(),
            _ => {
                for literal in ["true", "false", "null"] {
                    if let Some(rest) = self.0.as_str().strip_prefix(literal) {
                        self.0 = rest.chars();
                        return Ok(());
                    }
                }
                Err(MalformedRequest)
            }
        }
    }
}
