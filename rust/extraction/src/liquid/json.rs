// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `JSON.parse` semantics that serde_json does not keep in this workspace:
//! `Object.keys` order, lone surrogates and out-of-range numbers.
use std::collections::HashMap;

const MAX_DEPTH: usize = 256;

pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    /// UTF-16, since JSON escapes may hold lone surrogates.
    Text(Vec<u16>),
    Array(Vec<Json>),
    /// Unique keys in JavaScript enumeration order.
    Object(Vec<(Vec<u16>, Json)>),
}

pub enum Fail {
    Invalid,
    Defer(String),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        let Json::Object(entries) = self else {
            return None;
        };
        entries
            .iter()
            .find(|(name, _)| name.iter().copied().eq(key.encode_utf16()))
            .map(|(_, value)| value)
    }

    pub fn truthy(&self) -> bool {
        match self {
            Json::Null => false,
            Json::Bool(value) => *value,
            Json::Number(value) => *value != 0.0,
            Json::Text(text) => !text.is_empty(),
            Json::Array(_) | Json::Object(_) => true,
        }
    }
}

pub fn parse(text: &str) -> Result<Json, Fail> {
    let mut parser = Parser { text, at: 0 };
    let value = parser.value(0)?;
    parser.space();
    if parser.at == text.len() {
        Ok(value)
    } else {
        Err(Fail::Invalid)
    }
}

/// Canonical array index, 0 to 2^32 - 2.
fn array_index(key: &[u16]) -> Option<u32> {
    let text = String::from_utf16(key).ok()?;
    let index: u32 = text.parse().ok()?;
    (index != u32::MAX && index.to_string() == text).then_some(index)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let hit = self.peek() == Some(byte);
        self.at += usize::from(hit);
        hit
    }

    fn expect(&mut self, byte: u8) -> Result<(), Fail> {
        if self.eat(byte) {
            Ok(())
        } else {
            Err(Fail::Invalid)
        }
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, Fail> {
        if !self.text.as_bytes()[self.at..].starts_with(word.as_bytes()) {
            return Err(Fail::Invalid);
        }
        self.at += word.len();
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Result<Json, Fail> {
        if depth > MAX_DEPTH {
            return Err(Fail::Defer("defer: Liquid JSON nesting too deep".into()));
        }
        self.space();
        match self.peek() {
            Some(b'n') => self.literal("null", Json::Null),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'"') => self.string().map(Json::Text),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            _ => self.number(),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, Fail> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.space();
        if self.eat(b']') {
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.space();
            if self.eat(b']') {
                return Ok(Json::Array(items));
            }
            self.expect(b',')?;
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, Fail> {
        self.expect(b'{')?;
        let mut entries: Vec<(Vec<u16>, Json)> = Vec::new();
        self.space();
        if self.eat(b'}') {
            return Ok(Json::Object(entries));
        }
        let mut slots: HashMap<Vec<u16>, usize> = HashMap::new();
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            self.expect(b':')?;
            let value = self.value(depth + 1)?;
            // A repeated key keeps its first position and its last value.
            if let Some(&slot) = slots.get(&key) {
                entries[slot].1 = value;
            } else {
                slots.insert(key.clone(), entries.len());
                entries.push((key, value));
            }
            self.space();
            if self.eat(b'}') {
                break;
            }
            self.expect(b',')?;
        }
        // Stable sort: array indices ascending, then insertion order.
        entries.sort_by_cached_key(|(key, _)| {
            array_index(key).map_or((true, 0), |index| (false, index))
        });
        Ok(Json::Object(entries))
    }

    fn string(&mut self) -> Result<Vec<u16>, Fail> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            // Runs end on ASCII bytes, so slices stay on character boundaries.
            let start = self.at;
            while self
                .peek()
                .is_some_and(|b| b >= 0x20 && b != b'"' && b != b'\\')
            {
                self.at += 1;
            }
            out.extend(self.text[start..self.at].encode_utf16());
            if self.eat(b'"') {
                return Ok(out);
            }
            self.expect(b'\\')?;
            let escape = self.peek().ok_or(Fail::Invalid)?;
            self.at += 1;
            out.push(match escape {
                b'"' | b'\\' | b'/' => u16::from(escape),
                b'b' => 8,
                b'f' => 12,
                b'n' => 10,
                b'r' => 13,
                b't' => 9,
                b'u' => self.hex()?,
                _ => return Err(Fail::Invalid),
            });
        }
    }

    fn hex(&mut self) -> Result<u16, Fail> {
        let mut unit = 0;
        for _ in 0..4 {
            let digit = self
                .peek()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or(Fail::Invalid)?;
            unit = (unit << 4) | digit as u16;
            self.at += 1;
        }
        Ok(unit)
    }

    fn digits(&mut self) -> Result<(), Fail> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        if self.at == start {
            Err(Fail::Invalid)
        } else {
            Ok(())
        }
    }

    fn number(&mut self) -> Result<Json, Fail> {
        let start = self.at;
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        self.text[start..self.at]
            .parse()
            .map(Json::Number)
            .map_err(|_| Fail::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_json_grammar() {
        for good in [
            " [1, -0, 0.5e+3, 1E9, 1e999, true, false, null] ",
            r#"{"a":"\u00e9\n\/","b":{}}"#,
            "\"\u{1F600}\"",
        ] {
            assert!(parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "01",
            "1.",
            ".5",
            "+1",
            "-",
            "1e",
            "[1,]",
            "{\"a\":1,}",
            "{a:1}",
            "tru",
            "\"\n\"",
            "\"\\x\"",
            "\"\\u12g4\"",
            "\"a",
            "1 2",
            "\u{FEFF}1",
            "\u{A0}1",
            "NaN",
        ] {
            assert!(matches!(parse(bad), Err(Fail::Invalid)), "{bad:?}");
        }
    }

    #[test]
    fn combines_escaped_surrogate_pairs() {
        let Ok(Json::Text(text)) = parse(r#""\ud83d\ude00""#) else {
            panic!("expected text");
        };
        assert_eq!(String::from_utf16(&text).unwrap(), "\u{1F600}");
    }
}
