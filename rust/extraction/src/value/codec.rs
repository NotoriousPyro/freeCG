// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The stored form of the facts of one file. It holds each string and each key
//! list once, so it takes about a quarter of the JSON text and is read faster.
//!
//! First come the strings: how many, the length of each, then their text in one
//! piece. A decoded value keeps that piece and points into it. Then comes the
//! value. Every item starts with a number whose low three bits say what it is.
use super::{Map, Packer, Text, Value, INLINE};
use crate::files::FastMap;
use std::sync::Arc;

const BITS: u32 = 3;
const FIXED: u64 = 0;
const POSITIVE: u64 = 1;
const NEGATIVE: u64 = 2;
const STRING: u64 = 3;
const ARRAY: u64 = 4;
/// An object with its keys.
const OBJECT: u64 = 5;
/// An element of an array, with the number of its key list. A new number is
/// followed by the list.
const ELEMENT: u64 = 6;

const NULL: u64 = 0;
const FALSE: u64 = 1;
const TRUE: u64 = 2;
const FLOAT: u64 = 3;

/// Far more than any extractor nests.
pub(super) const DEPTH: usize = 4096;

fn number(mut n: u64, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

#[derive(Default)]
struct Writer<'v> {
    strings: FastMap<&'v str, u64>,
    list: Vec<&'v str>,
    shapes: FastMap<Vec<u64>, u64>,
    out: Vec<u8>,
}

impl<'v> Writer<'v> {
    fn head(&mut self, tag: u64, n: u64) {
        // Only an integer can need more than 61 bits.
        if n >> (64 - BITS) != 0 {
            self.head(FIXED, FLOAT + 1 + tag);
            self.out.extend(n.to_le_bytes());
        } else {
            number(n << BITS | tag, &mut self.out);
        }
    }

    fn string(&mut self, text: &'v str) -> u64 {
        let next = self.list.len() as u64;
        let known = *self.strings.entry(text).or_insert(next);
        if known == next {
            self.list.push(text);
        }
        known
    }

    fn value(&mut self, value: &'v Value, element: bool) {
        match value {
            Value::Null => self.head(FIXED, NULL),
            Value::Bool(b) => self.head(FIXED, if *b { TRUE } else { FALSE }),
            Value::Float(n) => {
                self.head(FIXED, FLOAT);
                self.out.extend(n.to_bits().to_le_bytes());
            }
            Value::Int(n) if *n >= 0 => self.head(POSITIVE, *n as u64),
            Value::Int(n) => self.head(NEGATIVE, !*n as u64),
            Value::Text(text) => {
                let at = self.string(text.as_str());
                self.head(STRING, at);
            }
            Value::Array(_) | Value::List(_) => {
                let items = value.as_array().unwrap_or_default();
                self.head(ARRAY, items.len() as u64);
                items.iter().for_each(|item| self.value(item, true));
            }
            Value::Object(_) | Value::Packed(_) => {
                let Some(map) = value.as_object() else { return };
                let keys: Vec<u64> = map.keys().map(|key| self.string(key)).collect();
                if !element {
                    self.head(OBJECT, keys.len() as u64);
                    for (key, (_, value)) in keys.into_iter().zip(map.iter()) {
                        number(key, &mut self.out);
                        self.value(value, false);
                    }
                    return;
                }
                let next = self.shapes.len() as u64;
                match self.shapes.get(&keys) {
                    Some(shape) => self.head(ELEMENT, *shape),
                    None => {
                        self.head(ELEMENT, next);
                        number(keys.len() as u64, &mut self.out);
                        keys.iter().for_each(|key| number(*key, &mut self.out));
                        self.shapes.insert(keys, next);
                    }
                }
                map.values().for_each(|value| self.value(value, false));
            }
        }
    }
}

/// The start of a stored value.
pub(super) enum Head {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// The order of a string.
    Text(usize),
    List(usize),
    Object(usize),
    Element(usize),
}

pub(super) struct Reader<'b> {
    rest: &'b [u8],
}

impl<'b> Reader<'b> {
    pub fn new(rest: &'b [u8]) -> Self {
        Self { rest }
    }

    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// The lengths of all strings, and their text in one piece.
    pub fn texts(&mut self) -> Option<(Vec<usize>, &'b str)> {
        let count = self.number()?;
        let mut lengths = Vec::with_capacity(self.count(count)?);
        let mut all = 0usize;
        for _ in 0..count {
            let len = self.index()?;
            all = all.checked_add(len)?;
            lengths.push(len);
        }
        let (text, rest) = self.rest.split_at_checked(all)?;
        self.rest = rest;
        Some((lengths, std::str::from_utf8(text).ok()?))
    }

    pub fn index(&mut self) -> Option<usize> {
        usize::try_from(self.number()?).ok()
    }

    pub fn head(&mut self) -> Option<Head> {
        let head = self.number()?;
        let n = head >> BITS;
        let at = usize::try_from(n).ok()?;
        Some(match head & ((1 << BITS) - 1) {
            FIXED => match n {
                NULL => Head::Null,
                FALSE => Head::Bool(false),
                TRUE => Head::Bool(true),
                FLOAT => Head::Float(f64::from_bits(u64::from_le_bytes(self.bytes()?))),
                _ => {
                    let large = u64::from_le_bytes(self.bytes()?);
                    Head::Int(integer(n - FLOAT - 1, large)?)
                }
            },
            STRING => Head::Text(at),
            ARRAY => Head::List(self.count(n)?),
            OBJECT => Head::Object(self.count(n)?),
            ELEMENT => Head::Element(at),
            tag => Head::Int(integer(tag, n)?),
        })
    }

    fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = self.rest.split_first()?;
            self.rest = rest;
            n |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    }

    fn bytes(&mut self) -> Option<[u8; 8]> {
        let (bytes, rest) = self.rest.split_first_chunk()?;
        self.rest = rest;
        Some(*bytes)
    }

    /// The number of items that follow. Each takes at least a byte.
    pub fn count(&self, n: u64) -> Option<usize> {
        let n = usize::try_from(n).ok()?;
        (n <= self.rest.len()).then_some(n)
    }
}

struct Values<'b> {
    reader: Reader<'b>,
    strings: Vec<Text>,
    shapes: Vec<Vec<Text>>,
    packer: Packer,
}

impl Values<'_> {
    fn key(&mut self) -> Option<&Text> {
        let at = self.reader.index()?;
        self.strings.get(at)
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        let depth = depth.checked_sub(1)?;
        Some(match self.reader.head()? {
            Head::Null => Value::Null,
            Head::Bool(b) => Value::Bool(b),
            Head::Int(n) => Value::Int(n),
            Head::Float(n) => Value::Float(n),
            Head::Text(at) => Value::Text(self.strings.get(at)?.clone()),
            Head::List(n) => {
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(self.value(depth)?);
                }
                Packer::list(items)
            }
            Head::Object(n) => {
                let mut items: Vec<(Text, Value)> = Vec::with_capacity(n);
                for _ in 0..n {
                    let key = self.key()?.clone();
                    if items.last().is_some_and(|(last, _)| *last >= key) {
                        return None;
                    }
                    items.push((key, self.value(depth)?));
                }
                Value::Object(Box::new(Map::Open(items)))
            }
            Head::Element(at) => {
                if at == self.shapes.len() {
                    let count = self.reader.number()?;
                    let mut keys: Vec<Text> = Vec::with_capacity(self.reader.count(count)?);
                    for _ in 0..count {
                        // The pool of key lists outlives the text of this file.
                        let key = Text::from(self.key()?.as_str());
                        if keys.last().is_some_and(|last| *last >= key) {
                            return None;
                        }
                        keys.push(key);
                    }
                    self.shapes.push(keys);
                }
                let count = self.shapes.get(at)?.len();
                let mut values = Vec::with_capacity(count);
                for _ in 0..count {
                    values.push(self.value(depth)?);
                }
                self.packer.element(&self.shapes[at], values)
            }
        })
    }
}

fn integer(tag: u64, n: u64) -> Option<i64> {
    let n = i64::try_from(n).ok()?;
    match tag {
        POSITIVE => Some(n),
        NEGATIVE => Some(!n),
        _ => None,
    }
}

impl Value {
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::default();
        writer.value(self, false);
        let mut out = Vec::new();
        number(writer.list.len() as u64, &mut out);
        for text in &writer.list {
            number(text.len() as u64, &mut out);
        }
        for text in &writer.list {
            out.extend(text.as_bytes());
        }
        out.extend(writer.out);
        out
    }

    /// Read what `encode` wrote, in the packed form. `None` if it is damaged.
    pub fn decode(bytes: &[u8]) -> Option<Value> {
        let mut reader = Reader::new(bytes);
        let (lengths, mut text) = reader.texts()?;
        let long = lengths.iter().filter(|len| **len > INLINE).sum();
        // Short strings need no place in the shared text.
        let mut shared = String::with_capacity(long);
        let mut parts = Vec::with_capacity(lengths.len());
        for len in lengths {
            let (part, rest) = text.split_at_checked(len)?;
            text = rest;
            parts.push((shared.len(), part));
            if len > INLINE {
                shared.push_str(part);
            }
        }
        let shared: Arc<Box<str>> = Arc::new(shared.into());
        let strings = parts.into_iter();
        let strings = strings.map(|(at, part)| Text::part(&shared, at, part));
        let mut values = Values {
            reader,
            strings: strings.collect(),
            shapes: Vec::new(),
            packer: Packer::default(),
        };
        let value = values.value(DEPTH)?;
        values.reader.is_empty().then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::super::json;
    use super::*;

    #[test]
    fn values_come_back_as_they_were() {
        let long = "a string that needs its own memory";
        let value = json!({
            "a": [{"id": long, "kind": "é", "n": 1}, {"id": long, "kind": "x", "n": -2}, {"id": long}],
            "at": [long, 5, 7, 300, 70000, 0, -1, -64, -65],
            "b": {"z": null, "a much longer key than most": 0.9, "é\n\"": 1.0, "t": true, "f": false},
            "c": [], "d": {}, "e": "", "list": [[[1], {}], [{"n": {"n": [null]}}]],
            "large": [i64::MAX, i64::MIN, i64::MAX >> 3, (i64::MAX >> 3) + 1, i64::MIN >> 3],
        });
        let bytes = value.encode();
        let back = Value::decode(&bytes).unwrap();
        assert_eq!(back, value);
        assert_eq!(back.to_string(), value.to_string());
        assert_eq!(back.encode(), bytes);
        assert_eq!(back["b"]["a much longer key than most"].as_f64(), Some(0.9));
        // One text of the file holds all of its long strings.
        let whole = |v: &Value| match v {
            Value::Text(Text::Part(_, _, of)) => Arc::as_ptr(of),
            other => panic!("{other} is not a part"),
        };
        assert_eq!(whole(&back["a"][0]["id"]), whole(&back["at"][0]));
        for plain in [json!(null), json!(7), json!("x"), json!([])] {
            assert_eq!(Value::decode(&plain.encode()), Some(plain));
        }
    }

    #[test]
    fn damaged_bytes_are_refused_without_a_panic() {
        let value = json!({"nodes": [{"id": "a long identifier", "n": 1}, {"id": "b", "n": 0.5}]});
        let bytes = value.encode();
        assert!((0..bytes.len()).all(|len| Value::decode(&bytes[..len]).is_none()));
        for at in 0..bytes.len() {
            for byte in 0..=u8::MAX {
                let mut changed = bytes.clone();
                changed[at] = byte;
                let _ = Value::decode(&changed);
            }
        }
        let mut longer = bytes;
        longer.push(0);
        assert!(Value::decode(&longer).is_none());
    }
}
