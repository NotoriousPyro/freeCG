// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A value that is read where it lies. It is one list of small numbers and one text, so
//! it takes about a tenth of a `Value` and nothing has to be decoded or freed for a use.
use super::codec::{Head, Reader};
use super::{Map, Value};
use std::cmp::Ordering;
use std::sync::LazyLock;

/// The low bits of a word say what the rest is.
const BITS: u32 = 3;
const FIXED: u32 = 0;
const NUMBER: u32 = 1;
/// The place of a number that needs two words.
const LARGE: u32 = 2;
/// A string by its order.
const STRING: u32 = 3;
/// The place of the length, before the items.
const LIST: u32 = 4;
/// The place of the length, before each key and its value.
const OBJECT: u32 = 5;

const NULL: u32 = 0;
const FALSE: u32 = 1 << BITS;
const TRUE: u32 = 2 << BITS;

/// Words in the least bytes that fit all of a file, since a large project has 44 million.
enum Words {
    Two(Box<[u16]>),
    Three(Box<[[u8; 3]]>),
    Four(Box<[u32]>),
}

impl Words {
    fn at(&self, at: usize) -> u32 {
        match self {
            Self::Two(words) => words[at].into(),
            Self::Three(words) => {
                let [a, b, c] = words[at];
                u32::from_le_bytes([a, b, c, 0])
            }
            Self::Four(words) => words[at],
        }
    }
}

impl From<Vec<u32>> for Words {
    fn from(words: Vec<u32>) -> Self {
        let bytes = |word: &u32| word.to_le_bytes();
        match words.iter().max().copied().unwrap_or(0) {
            0..=0xFFFF => Self::Two(words.iter().map(|word| *word as u16).collect()),
            0x1_0000..=0xFF_FFFF => {
                let words = words.iter().map(bytes).map(|[a, b, c, _]| [a, b, c]);
                Self::Three(words.collect())
            }
            _ => Self::Four(words.into()),
        }
    }
}

pub struct Flat {
    words: Words,
    /// Where each string ends in the text.
    ends: Box<[u32]>,
    text: Box<str>,
    root: u32,
}

/// One value of a `Flat`. Two are `same` if they are at one place.
#[derive(Clone, Copy)]
pub struct Cell<'a> {
    of: &'a Flat,
    word: u32,
}

/// The items of a list.
#[derive(Clone, Copy)]
pub struct Cells<'a> {
    of: &'a Flat,
    start: usize,
    len: usize,
}

struct Writer<'b> {
    reader: Reader<'b>,
    words: Vec<u32>,
    /// Keys of objects that are items of a list.
    shapes: Vec<Vec<u32>>,
}

/// A number that fits into a word next to the tag.
fn word(tag: u32, n: usize) -> Option<u32> {
    let n = u32::try_from(n).ok()?;
    (n >> (32 - BITS) == 0).then_some(n << BITS | tag)
}

impl Writer<'_> {
    /// Room for a list of values.
    fn room(&mut self, len: usize, size: usize) -> Option<usize> {
        let at = self.words.len();
        self.words.push(u32::try_from(len).ok()?);
        self.words.resize(at + 1 + size, NULL);
        Some(at)
    }

    fn object(&mut self, keys: &[u32], strings: &Strings<'_>, depth: usize) -> Option<u32> {
        let at = self.room(keys.len(), keys.len() * 2)?;
        let mut last = None;
        for (i, key) in keys.iter().enumerate() {
            let text = Some(strings.get(*key as usize)?);
            if last >= text {
                return None;
            }
            last = text;
            self.words[at + 1 + i * 2] = *key;
            self.words[at + 2 + i * 2] = self.value(strings, depth)?;
        }
        word(OBJECT, at)
    }

    fn value(&mut self, strings: &Strings<'_>, depth: usize) -> Option<u32> {
        let depth = depth.checked_sub(1)?;
        Some(match self.reader.head()? {
            Head::Null => NULL,
            Head::Bool(false) => FALSE,
            Head::Bool(true) => TRUE,
            // No script has one.
            Head::Float(_) => return None,
            Head::Int(n) => {
                let small = usize::try_from(n).ok().and_then(|n| word(NUMBER, n));
                match small {
                    Some(word) => word,
                    None => {
                        let at = self.words.len();
                        let bits = n as u64;
                        self.words.extend([bits as u32, (bits >> 32) as u32]);
                        word(LARGE, at)?
                    }
                }
            }
            Head::Text(at) => {
                strings.get(at)?;
                word(STRING, at)?
            }
            Head::List(len) => {
                let at = self.room(len, len)?;
                for i in 0..len {
                    self.words[at + 1 + i] = self.value(strings, depth)?;
                }
                word(LIST, at)?
            }
            Head::Object(len) => {
                let at = self.room(len, len * 2)?;
                let mut last = None;
                for i in 0..len {
                    let key = self.reader.index()?;
                    let text = Some(strings.get(key)?);
                    if last >= text {
                        return None;
                    }
                    last = text;
                    self.words[at + 1 + i * 2] = u32::try_from(key).ok()?;
                    self.words[at + 2 + i * 2] = self.value(strings, depth)?;
                }
                word(OBJECT, at)?
            }
            Head::Element(shape) => {
                if shape == self.shapes.len() {
                    let count = self.reader.index()?;
                    let mut keys = Vec::with_capacity(self.reader.count(count as u64)?);
                    for _ in 0..count {
                        keys.push(u32::try_from(self.reader.index()?).ok()?);
                    }
                    self.shapes.push(keys);
                }
                let keys = self.shapes.get(shape)?.clone();
                self.object(&keys, strings, depth)?
            }
        })
    }
}

struct Strings<'f> {
    ends: &'f [u32],
    text: &'f str,
}

impl<'f> Strings<'f> {
    fn get(&self, at: usize) -> Option<&'f str> {
        let end = *self.ends.get(at)? as usize;
        let start = at.checked_sub(1).map_or(0, |at| self.ends[at] as usize);
        self.text.get(start..end)
    }
}

impl Flat {
    /// Read what `Value::encode` wrote. `None` if it is damaged.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let (lengths, text) = reader.texts()?;
        let mut ends = Vec::with_capacity(lengths.len());
        let mut end = 0;
        for len in lengths {
            end += len;
            ends.push(u32::try_from(end).ok()?);
        }
        let strings = Strings { ends: &ends, text };
        let mut writer = Writer {
            reader,
            words: Vec::with_capacity(bytes.len() / 2),
            shapes: Vec::new(),
        };
        let root = writer.value(&strings, super::codec::DEPTH)?;
        writer.reader.is_empty().then(|| Self {
            words: writer.words.into(),
            text: text.into(),
            ends: ends.into(),
            root,
        })
    }

    /// Null.
    pub fn none() -> &'static Self {
        static NONE: LazyLock<Flat> = LazyLock::new(|| Flat {
            words: Vec::new().into(),
            ends: Box::default(),
            text: Box::default(),
            root: NULL,
        });
        &NONE
    }

    pub fn root(&self) -> Cell<'_> {
        Cell {
            of: self,
            word: self.root,
        }
    }

    fn string(&self, at: u32) -> &str {
        let strings = Strings {
            ends: &self.ends,
            text: &self.text,
        };
        strings.get(at as usize).unwrap_or_default()
    }
}

impl<'a> Cell<'a> {
    fn tag(self) -> (u32, usize) {
        (self.word & ((1 << BITS) - 1), (self.word >> BITS) as usize)
    }

    fn with(self, word: u32) -> Self {
        Self { word, ..self }
    }

    pub fn as_str(self) -> Option<&'a str> {
        match self.tag() {
            (STRING, at) => Some(self.of.string(at as u32)),
            _ => None,
        }
    }

    fn as_i64(self) -> Option<i64> {
        match self.tag() {
            (NUMBER, n) => Some(n as i64),
            (LARGE, at) => {
                let [low, high] = [at, at + 1].map(|at| self.of.words.at(at));
                Some((u64::from(high) << 32 | u64::from(low)) as i64)
            }
            _ => None,
        }
    }

    pub fn as_u64(self) -> Option<u64> {
        self.as_i64().and_then(|n| u64::try_from(n).ok())
    }

    pub fn is_list(self) -> bool {
        self.tag().0 == LIST
    }

    /// The items of a list, or none.
    pub fn list(self) -> Cells<'a> {
        let (start, len) = match self.tag() {
            (LIST, at) => (at + 1, self.of.words.at(at) as usize),
            _ => (0, 0),
        };
        let of = self.of;
        Cells { of, start, len }
    }

    /// Item of a list, or null.
    pub fn at(self, at: usize) -> Self {
        self.list().get(at).unwrap_or(self.with(NULL))
    }

    /// The number of keys of an object, and the place of the first.
    fn pairs(self) -> (usize, usize) {
        match self.tag() {
            (OBJECT, at) => (self.of.words.at(at) as usize, at + 1),
            _ => (0, 0),
        }
    }

    /// The key at a place, with its value.
    fn pair(self, at: usize) -> (&'a str, Self) {
        let [key, value] = [at, at + 1].map(|at| self.of.words.at(at));
        (self.of.string(key), self.with(value))
    }

    /// A key of an object as it lies there, with its value.
    pub fn entry(self, key: &str) -> Option<(&'a str, Self)> {
        let (mut len, mut start) = self.pairs();
        while len > 0 {
            let half = len / 2;
            let pair = self.pair(start + half * 2);
            match pair.0.cmp(key) {
                Ordering::Equal => return Some(pair),
                Ordering::Greater => len = half,
                Ordering::Less => {
                    start += half * 2 + 2;
                    len -= half + 1;
                }
            }
        }
        None
    }

    /// The value of a key, or null.
    pub fn key(self, key: &str) -> Self {
        self.entry(key).map_or(self.with(NULL), |(_, value)| value)
    }

    pub fn same(self, other: Cell<'_>) -> bool {
        std::ptr::eq(self.of, other.of) && self.word == other.word
    }

    pub fn value(self) -> Value {
        match self.tag() {
            (FIXED, _) if self.word == NULL => Value::Null,
            (FIXED, _) => Value::Bool(self.word == TRUE),
            (NUMBER | LARGE, _) => self.as_i64().map_or(Value::Null, Value::Int),
            (STRING, at) => self.of.string(at as u32).into(),
            (LIST, _) => Value::Array(Box::new(self.list().iter().map(Self::value).collect())),
            _ => {
                let (len, start) = self.pairs();
                let pairs = (0..len).map(|i| self.pair(start + i * 2));
                let pairs = pairs.map(|(key, value)| (key, value.value()));
                Value::Object(Box::new(pairs.collect::<Map>()))
            }
        }
    }
}

impl PartialEq for Cell<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self.as_str(), other.as_str()) {
            (None, None) => self.same(*other) || self.value() == other.value(),
            (own, other) => own == other,
        }
    }
}

impl PartialEq<str> for Cell<'_> {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == Some(other)
    }
}

impl PartialEq<&str> for Cell<'_> {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == Some(other)
    }
}

impl PartialEq<bool> for Cell<'_> {
    fn eq(&self, other: &bool) -> bool {
        self.word == if *other { TRUE } else { FALSE }
    }
}

impl<'a> Cells<'a> {
    pub fn len(self) -> usize {
        self.len
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn get(self, at: usize) -> Option<Cell<'a>> {
        let of = self.of;
        (at < self.len).then(|| Cell {
            of,
            word: of.words.at(self.start + at),
        })
    }

    /// Item at a place, or null.
    pub fn at(self, at: usize) -> Cell<'a> {
        let (of, word) = (self.of, NULL);
        self.get(at).unwrap_or(Cell { of, word })
    }

    pub fn last(self) -> Option<Cell<'a>> {
        self.get(self.len().checked_sub(1)?)
    }

    pub fn iter(self) -> impl DoubleEndedIterator<Item = Cell<'a>> + ExactSizeIterator + Clone {
        (0..self.len).map(move |at| self.at(at))
    }

    /// The items from a place that has their number.
    pub fn counted(self, at: usize) -> Self {
        let len = self.at(at).as_u64().unwrap_or(0) as usize;
        let start = at + 1;
        let fits = start.checked_add(len).is_some_and(|end| end <= self.len);
        Self {
            of: self.of,
            start: self.start + start,
            len: if fits { len } else { 0 },
        }
    }

    pub fn same(self, other: Cells<'_>) -> bool {
        std::ptr::eq(self.of, other.of) && (self.start, self.len) == (other.start, other.len)
    }
}

#[cfg(test)]
mod tests {
    use super::super::json;
    use super::*;

    #[test]
    fn cells_read_what_was_stored() {
        let value = json!({
            "a": [{"id": "x", "n": 1}, {"id": "é", "n": -2}, [[], [true, false, null]]],
            "b": {"z": "", "zz": {"k": [7]}},
            "large": [u32::MAX, i64::MAX, i64::MIN, 0, 1 << 29, (1 << 29) - 1],
            "row": ["none", 2, "m", 5, 9, "last"],
        });
        let bytes = value.encode();
        let flat = Flat::read(&bytes).unwrap();
        let root = flat.root();
        assert_eq!(root.value(), value);
        assert_eq!(root.value().to_string(), value.to_string());
        assert_eq!(root.entry("a").unwrap().0, "a");
        assert!(root.entry("c").is_none() && root.at(0).entry("a").is_none());
        let a = root.key("a");
        assert_eq!(a.at(1).key("id").as_str(), Some("é"));
        assert!(a.at(1).key("n").as_u64().is_none());
        assert!(a.at(2).at(1).at(0) == true && a.at(2).at(1).at(1) == false);
        assert!(a.at(2).at(1).at(2) != false && a.at(9) != false);
        assert!(a.at(2).is_list() && a.at(2).at(0).list().is_empty() && !a.at(0).is_list());
        let row = root.key("row").list().counted(1);
        assert_eq!((row.len(), row.at(1).as_u64()), (2, Some(5)));
        assert!(row.at(0) == "m" && row.at(2) != "last" && row.last().unwrap() != "last");
        assert!(root.key("row").list().counted(5).is_empty());
        assert!(a.same(root.key("a")) && !a.same(root));
        for plain in [json!(null), json!(7), json!("x"), json!([]), json!({})] {
            assert_eq!(Flat::read(&plain.encode()).unwrap().root().value(), plain);
        }
    }

    #[test]
    fn each_width_of_words_reads_the_same() {
        for (most, bytes) in [(9, 2), (1 << 13, 3), (1 << 21, 4)] {
            let value = json!({"a": [0, 1, "x", most - 1, most], "b": {"c": [most, "y"]}});
            let flat = Flat::read(&value.encode()).unwrap();
            let width = match &flat.words {
                Words::Two(_) => 2,
                Words::Three(_) => 3,
                Words::Four(_) => 4,
            };
            assert_eq!((width, flat.root().value()), (bytes, value));
        }
    }

    #[test]
    fn damaged_bytes_are_refused_without_a_panic() {
        let value = json!({"a": [{"id": "a long identifier", "n": 1}, {"id": "b", "n": i64::MAX}]});
        let bytes = value.encode();
        assert!((0..bytes.len()).all(|len| Flat::read(&bytes[..len]).is_none()));
        for at in 0..bytes.len() {
            for byte in 0..=u8::MAX {
                let mut changed = bytes.clone();
                changed[at] = byte;
                let flat = Flat::read(&changed).map(|flat| flat.root().value());
                assert_eq!(flat, Value::decode(&changed).filter(|_| flat.is_some()));
            }
        }
    }
}
