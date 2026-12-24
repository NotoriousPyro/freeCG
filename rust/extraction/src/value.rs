// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! JSON values that a large repository can hold in memory by the million.
//!
//! The interface follows `serde_json::Value`. A value takes 16 bytes, strings of
//! up to 14 bytes need no allocation, and a packed file shares its long strings
//! and the key lists of equal objects. A decoded file has one text for them all. Object keys are always sorted, so the
//! text form is the same as before.
use serde::de::{DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::ops::{Index, IndexMut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

mod codec;
pub(crate) mod flat;
mod slab;
use slab::{Count, Itself, Slab};

const INLINE: usize = 14;

/// A string without its own allocation if it is short.
#[derive(Clone)]
pub enum Text {
    Short(u8, [u8; INLINE]),
    Long(Arc<Box<str>>),
    /// Length and start of a part of a text that many strings share.
    Part([u8; 3], u32, Arc<Box<str>>),
}

fn part(len: [u8; 3], at: u32, of: &str) -> &str {
    let len = u32::from_le_bytes([len[0], len[1], len[2], 0]);
    &of[at as usize..at as usize + len as usize]
}

impl Text {
    pub fn as_str(&self) -> &str {
        match self {
            // SAFETY: only `From<&str>` makes this variant, from a whole string.
            Text::Short(len, bytes) => unsafe {
                std::str::from_utf8_unchecked(&bytes[..usize::from(*len)])
            },
            Text::Long(text) => text,
            Text::Part(len, at, of) => part(*len, *at, of),
        }
    }

    /// The string `text`. If it is long, `all` has it at a place too.
    fn part(all: &Arc<Box<str>>, at: usize, text: &str) -> Self {
        let place = (u32::try_from(text.len()).ok()).zip(u32::try_from(at).ok());
        match place.map(|(len, at)| (len.to_le_bytes(), at)) {
            Some(([a, b, c, 0], at)) if text.len() > INLINE => {
                Text::Part([a, b, c], at, all.clone())
            }
            _ => text.into(),
        }
    }

    fn as_bytes(&self) -> &[u8] {
        match self {
            Text::Short(len, bytes) => &bytes[..usize::from(*len)],
            Text::Long(text) => text.as_bytes(),
            Text::Part(len, at, of) => part(*len, *at, of).as_bytes(),
        }
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        if text.len() <= INLINE {
            let mut bytes = [0; INLINE];
            bytes[..text.len()].copy_from_slice(text.as_bytes());
            Text::Short(text.len() as u8, bytes)
        } else {
            Text::Long(Arc::new(text.into()))
        }
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Text::Long(a), Text::Long(b)) => Arc::ptr_eq(a, b) || a == b,
            (Text::Part(len, at, of), Text::Part(other, start, all))
                if len == other && at == start && Arc::ptr_eq(of, all) =>
            {
                true
            }
            _ => self.as_bytes() == other.as_bytes(),
        }
    }
}
impl Eq for Text {}
impl PartialOrd for Text {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Text {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}
impl std::hash::Hash for Text {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

#[derive(Clone, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Text),
    Array(Box<Vec<Value>>),
    Object(Box<Map>),
    /// As `Array` and `Object`, for values that nobody changes. The first change makes
    /// them one of those.
    List(Slab<Itself>),
    Packed(Slab<Fields>),
}

/// The number is that of a shape in `NUMBERED`.
pub struct Fields;

impl Count for Fields {
    fn of(number: u32) -> usize {
        shape(number).keys.len()
    }
}

/// The shapes of `SHAPES` by number.
static NUMBERED: [OnceLock<&'static Shape>; POOL] = [const { OnceLock::new() }; POOL];

fn shape(number: u32) -> &'static Shape {
    let shape = NUMBERED[number as usize].get();
    shape.expect("only a known shape has a number")
}

const _: () = assert!(std::mem::size_of::<Value>() == 16);

static NULL: Value = Value::Null;

/// Sorted keys of many equal objects.
pub struct Shape {
    keys: Box<[Text]>,
    /// Position of a key by a cheap hash, `NONE` without one or `MANY`.
    slots: [u8; SLOTS],
    number: u32,
}

const SLOTS: usize = 64;
const NONE: u8 = 255;
const MANY: u8 = 254;

fn slot(key: &[u8]) -> usize {
    let (Some(&first), Some(&last)) = (key.first(), key.last()) else {
        return 0;
    };
    let middle = key[key.len() / 2];
    (key.len() * 7 + usize::from(first) * 3 + usize::from(last) * 5 + usize::from(middle)) % SLOTS
}

impl Shape {
    fn new(keys: Box<[Text]>, number: u32) -> Self {
        let mut slots = [NONE; SLOTS];
        for (i, key) in keys.iter().enumerate() {
            let slot = &mut slots[slot(key.as_bytes())];
            *slot = if *slot == NONE && i < usize::from(MANY) {
                i as u8
            } else {
                MANY
            };
        }
        Self {
            keys,
            slots,
            number,
        }
    }

    fn find(&self, key: &str) -> Option<usize> {
        match self.slots[slot(key.as_bytes())] {
            NONE => None,
            MANY => self
                .keys
                .binary_search_by(|k| k.as_bytes().cmp(key.as_bytes()))
                .ok(),
            i => {
                let i = usize::from(i);
                (self.keys[i].as_bytes() == key.as_bytes()).then_some(i)
            }
        }
    }
}

#[derive(Clone)]
pub enum Map {
    Open(Vec<(Text, Value)>),
    Packed(&'static Shape, Box<[Value]>),
}

/// An object to read.
#[derive(Clone, Copy)]
pub enum Object<'v> {
    Open(&'v [(Text, Value)]),
    Packed(&'static Shape, &'v [Value]),
}

impl<'v> Object<'v> {
    pub fn len(self) -> usize {
        match self {
            Self::Open(items) => items.len(),
            Self::Packed(_, values) => values.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, key: &str) -> Option<&'v Value> {
        match self {
            Self::Open(items) => Some(&items[Map::position(items, key).ok()?].1),
            Self::Packed(shape, values) => Some(&values[shape.find(key)?]),
        }
    }

    pub fn contains_key(self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn iter(self) -> Iter<'v> {
        Iter { map: self, at: 0 }
    }

    pub fn keys(self) -> impl Iterator<Item = &'v str> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(self) -> impl Iterator<Item = &'v Value> {
        self.iter().map(|(_, v)| v)
    }
}

impl<'v> IntoIterator for Object<'v> {
    type Item = (&'v str, &'v Value);
    type IntoIter = Iter<'v>;
    fn into_iter(self) -> Iter<'v> {
        self.iter()
    }
}

impl PartialEq for Object<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Default for Map {
    fn default() -> Self {
        Map::Open(Vec::new())
    }
}

impl Map {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn view(&self) -> Object<'_> {
        match self {
            Map::Open(items) => Object::Open(items),
            Map::Packed(shape, values) => Object::Packed(shape, values),
        }
    }

    pub fn len(&self) -> usize {
        self.view().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn position(items: &[(Text, Value)], key: &str) -> Result<usize, usize> {
        items.binary_search_by(|(k, _)| k.as_bytes().cmp(key.as_bytes()))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.view().get(key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    fn open(&mut self) -> &mut Vec<(Text, Value)> {
        if let Map::Packed(shape, values) = self {
            let values = std::mem::take(values).into_vec();
            *self = Map::Open(shape.keys.iter().cloned().zip(values).collect());
        }
        match self {
            Map::Open(items) => items,
            Map::Packed(..) => unreachable!("opened above"),
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            Map::Open(items) => {
                let at = Self::position(items, key).ok()?;
                Some(&mut items[at].1)
            }
            Map::Packed(shape, values) => Some(&mut values[shape.find(key)?]),
        }
    }

    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        let (slot, known) = self.slot(&key);
        let old = std::mem::replace(slot, value);
        known.then_some(old)
    }

    pub fn set(&mut self, key: &str, value: Value) {
        *self.slot(key).0 = value;
    }

    /// The value of a key, added as null if missing, and whether it was there.
    fn slot(&mut self, key: &str) -> (&mut Value, bool) {
        let items = self.open();
        let (at, known) = match Self::position(items, key) {
            Ok(at) => (at, true),
            Err(at) => {
                items.insert(at, (key.into(), Value::Null));
                (at, false)
            }
        };
        (&mut items[at].1, known)
    }

    pub fn remove(&mut self, key: &str) -> Option<Value> {
        self.get(key)?;
        let items = self.open();
        let at = Self::position(items, key).ok()?;
        Some(items.remove(at).1)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&str, &mut Value) -> bool) {
        self.open().retain_mut(|(k, v)| keep(k.as_str(), v));
    }

    pub fn entry(&mut self, key: impl AsRef<str>) -> Entry<'_> {
        let (value, known) = self.slot(key.as_ref());
        Entry { value, known }
    }

    pub fn iter(&self) -> Iter<'_> {
        self.view().iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.iter().map(|(_, v)| v)
    }

    fn values_mut(&mut self) -> Box<dyn Iterator<Item = &mut Value> + '_> {
        match self {
            Map::Open(items) => Box::new(items.iter_mut().map(|(_, v)| v)),
            Map::Packed(_, values) => Box::new(values.iter_mut()),
        }
    }
}

/// A key that `Map::entry` has already added, with null if it was missing.
pub struct Entry<'m> {
    value: &'m mut Value,
    known: bool,
}

impl<'m> Entry<'m> {
    pub fn or_insert_with(self, value: impl FnOnce() -> Value) -> &'m mut Value {
        if !self.known {
            *self.value = value();
        }
        self.value
    }

    pub fn or_insert(self, value: Value) -> &'m mut Value {
        self.or_insert_with(|| value)
    }

    pub fn and_modify(self, change: impl FnOnce(&mut Value)) -> Self {
        if self.known {
            change(self.value);
        }
        self
    }
}

pub struct Iter<'m> {
    map: Object<'m>,
    at: usize,
}

impl<'m> Iterator for Iter<'m> {
    type Item = (&'m str, &'m Value);
    fn next(&mut self) -> Option<Self::Item> {
        let at = self.at;
        self.at += 1;
        match self.map {
            Object::Open(items) => items.get(at).map(|(k, v)| (k.as_str(), v)),
            Object::Packed(shape, values) => Some((shape.keys.get(at)?.as_str(), values.get(at)?)),
        }
    }
}

impl<'m> IntoIterator for &'m Map {
    type Item = (&'m str, &'m Value);
    type IntoIter = Iter<'m>;
    fn into_iter(self) -> Iter<'m> {
        self.iter()
    }
}

impl IntoIterator for Map {
    type Item = (String, Value);
    type IntoIter =
        std::iter::Map<std::vec::IntoIter<(Text, Value)>, fn((Text, Value)) -> Self::Item>;
    fn into_iter(mut self) -> Self::IntoIter {
        std::mem::take(self.open())
            .into_iter()
            .map(|(k, v)| (k.as_str().to_owned(), v))
    }
}

impl<K: AsRef<str>, V: Into<Value>> FromIterator<(K, V)> for Map {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(items: I) -> Self {
        let mut map = Map::new();
        for (key, value) in items {
            map.set(key.as_ref(), value.into());
        }
        map
    }
}

impl PartialEq for Map {
    fn eq(&self, other: &Self) -> bool {
        self.view() == other.view()
    }
}

impl Index<&str> for Map {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        self.get(key).unwrap_or(&NULL)
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => a == b,
            _ => match (self.as_array(), other.as_array()) {
                (Some(a), Some(b)) => a == b,
                (None, None) => match (self.as_object(), other.as_object()) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                },
                _ => false,
            },
        }
    }
}

// JSON has no number that differs from itself.
impl Eq for Value {}
impl std::hash::Hash for Value {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Value::Null => {}
            Value::Bool(b) => b.hash(state),
            Value::Int(n) => n.hash(state),
            Value::Float(n) => n.to_bits().hash(state),
            Value::Text(text) => text.hash(state),
            Value::Array(_) | Value::List(_) => self.as_array().hash(state),
            Value::Object(_) | Value::Packed(_) => {
                let items = self.as_object().into_iter().flatten();
                items.for_each(|item| item.hash(state));
            }
        }
    }
}

/// Position in an array or key of an object.
pub trait Key {
    fn of<'v>(&self, value: &'v Value) -> Option<&'v Value>;
    fn slot<'v>(&self, value: &'v mut Value) -> &'v mut Value;
}

impl Key for str {
    fn of<'v>(&self, value: &'v Value) -> Option<&'v Value> {
        let map = value.as_object()?;
        let found = map.get(self);
        // `Doc` keeps these apart, and a reader has to ask it for them.
        debug_assert!(
            found.is_some()
                || !matches!(self, "uses" | "edges")
                || !map.contains_key("unresolvedReferences"),
            "{self} is read from where it is not kept"
        );
        found
    }
    fn slot<'v>(&self, value: &'v mut Value) -> &'v mut Value {
        if value.is_null() {
            *value = Value::Object(Box::default());
        }
        if !value.is_object() {
            panic!("no key {self:?} in {value}");
        }
        let map = value.as_object_mut().expect("an object");
        // Looking twice keeps a packed object packed.
        if map.contains_key(self) {
            return map.get_mut(self).expect("known key");
        }
        map.slot(self).0
    }
}

impl Key for String {
    fn of<'v>(&self, value: &'v Value) -> Option<&'v Value> {
        self.as_str().of(value)
    }
    fn slot<'v>(&self, value: &'v mut Value) -> &'v mut Value {
        self.as_str().slot(value)
    }
}

impl Key for usize {
    fn of<'v>(&self, value: &'v Value) -> Option<&'v Value> {
        value.as_array()?.get(*self)
    }
    fn slot<'v>(&self, value: &'v mut Value) -> &'v mut Value {
        if !value.is_array() {
            panic!("no index {self} in {value}");
        }
        &mut value.as_array_mut().expect("a list")[*self]
    }
}

impl<K: Key + ?Sized> Key for &K {
    fn of<'v>(&self, value: &'v Value) -> Option<&'v Value> {
        (**self).of(value)
    }
    fn slot<'v>(&self, value: &'v mut Value) -> &'v mut Value {
        (**self).slot(value)
    }
}

impl<K: Key> Index<K> for Value {
    type Output = Value;
    fn index(&self, key: K) -> &Value {
        key.of(self).unwrap_or(&NULL)
    }
}

impl<K: Key> IndexMut<K> for Value {
    fn index_mut(&mut self, key: K) -> &mut Value {
        key.slot(self)
    }
}

impl Value {
    pub fn get(&self, key: impl Key) -> Option<&Value> {
        key.of(self)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.as_object_mut()?.get_mut(key)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            Value::List(items) => Some(items.values()),
            _ => None,
        }
    }

    /// The form that can change.
    fn thaw(&mut self) {
        if !matches!(self, Value::List(_) | Value::Packed(_)) {
            return;
        }
        *self = match std::mem::take(self) {
            Value::List(items) => Value::Array(Box::new(items.into_vec())),
            Value::Packed(items) => {
                let shape = shape(items.number());
                Value::Object(Box::new(Map::Packed(shape, items.into_vec().into())))
            }
            other => other,
        };
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value>> {
        self.thaw();
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<Object<'_>> {
        match self {
            Value::Object(map) => Some(map.view()),
            Value::Packed(items) => Some(Object::Packed(shape(items.number()), items.values())),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Map> {
        self.thaw();
        match self {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_i64()?.try_into().ok()
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(n) => Some(*n as f64),
            Value::Float(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Value::Text(_))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Value::Array(_) | Value::List(_))
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_) | Value::Packed(_))
    }

    pub fn is_u64(&self) -> bool {
        self.as_u64().is_some()
    }

    pub fn take(&mut self) -> Value {
        std::mem::take(self)
    }

    /// Read a file's facts straight into the packed form.
    pub fn parse(text: &str) -> serde_json::Result<Value> {
        let mut packer = Packer::default();
        let mut input = serde_json::Deserializer::from_str(text);
        let value = Seed {
            packer: Some(&mut packer),
            element: false,
        }
        .deserialize(&mut input)?;
        input.end()?;
        Ok(value)
    }

    /// An object with few kinds of keys in as little memory as an element of an array.
    pub fn compact(mut self) -> Value {
        thread_local! {
            static PACKER: RefCell<Packer> = RefCell::default();
        }
        let Some(map) = self.as_object_mut() else {
            return self;
        };
        let (keys, values): (Vec<_>, Vec<_>) = std::mem::take(map.open()).into_iter().unzip();
        PACKER.with_borrow_mut(|packer| packer.element(&keys, values))
    }

    /// Share repeated strings and key lists, and release spare capacity.
    pub fn packed(mut self) -> Value {
        self.pack(&mut Packer::default(), false);
        self
    }

    fn pack(&mut self, packer: &mut Packer, element: bool) {
        match self {
            Value::Text(text) => packer.share(text),
            Value::Array(items) => {
                items.iter_mut().for_each(|v| v.pack(packer, true));
                items.shrink_to_fit();
            }
            Value::Object(map) => {
                map.values_mut().for_each(|v| v.pack(packer, false));
                if let Map::Open(items) = &mut **map {
                    **map = packer.map(std::mem::take(items), element);
                }
            }
            _ => {}
        }
    }
}

/// Key lists of array elements. They come from the extractors' code, so they are
/// few. A full pool leaves further objects open.
static SHAPES: LazyLock<Mutex<HashMap<&'static [Text], &'static Shape>>> =
    LazyLock::new(Mutex::default);
const POOL: usize = 4096;

/// A long string that a set finds by its content.
#[derive(PartialEq, Eq, Hash)]
struct Shared(Arc<Box<str>>);

impl std::borrow::Borrow<str> for Shared {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// Shares strings within one file.
#[derive(Default)]
struct Packer {
    strings: HashSet<Shared>,
    shapes: Vec<&'static Shape>,
}

impl Packer {
    fn share(&mut self, text: &mut Text) {
        if let Text::Long(long) = text {
            match self.strings.get::<str>(long) {
                Some(known) => *long = known.0.clone(),
                None => {
                    self.strings.insert(Shared(long.clone()));
                }
            }
        }
    }

    fn text(&mut self, text: &str) -> Text {
        if text.len() <= INLINE {
            return text.into();
        }
        match self.strings.get(text) {
            Some(known) => Text::Long(known.0.clone()),
            None => {
                let long: Arc<Box<str>> = Arc::new(text.into());
                self.strings.insert(Shared(long.clone()));
                Text::Long(long)
            }
        }
    }

    fn shape<'k>(
        &mut self,
        wanted: impl ExactSizeIterator<Item = &'k Text> + Clone,
    ) -> Option<&'static Shape> {
        let equal = |s: &Shape| s.keys.len() == wanted.len() && s.keys.iter().eq(wanted.clone());
        if let Some(at) = self.shapes.iter().position(|s| equal(s)) {
            // Neighbouring elements are mostly alike.
            self.shapes.swap(0, at);
            return Some(self.shapes[0]);
        }
        // The pool lives on, so it takes no part of the text of a file.
        let keys: Box<[Text]> = wanted.map(|k| k.as_str().into()).collect();
        let mut pool = SHAPES.lock().ok()?;
        let shape = match pool.get(&*keys) {
            Some(shape) => *shape,
            None if pool.len() >= POOL => return None,
            None => {
                let number = pool.len() as u32;
                let shape: &'static Shape = Box::leak(Box::new(Shape::new(keys, number)));
                let _ = NUMBERED[number as usize].set(shape);
                pool.insert(&shape.keys, shape);
                shape
            }
        };
        self.shapes.push(shape);
        Some(shape)
    }

    /// `items` are sorted by key.
    fn map(&mut self, mut items: Vec<(Text, Value)>, element: bool) -> Map {
        if element && !items.is_empty() {
            if let Some(shape) = self.shape(items.iter().map(|(k, _)| k)) {
                return Map::Packed(shape, items.into_iter().map(|(_, v)| v).collect());
            }
        }
        items.shrink_to_fit();
        Map::Open(items)
    }

    /// An element of an array from its sorted keys and their values.
    fn element(&mut self, keys: &[Text], values: Vec<Value>) -> Value {
        let shape = self.shape(keys.iter()).filter(|_| !keys.is_empty());
        let packed = match shape {
            Some(shape) => Slab::new(shape.number, values),
            None => Err(values),
        };
        packed.map_or_else(
            |values| Map::Open(keys.iter().cloned().zip(values).collect()).into(),
            Value::Packed,
        )
    }

    /// A list that nobody changes.
    fn list(items: Vec<Value>) -> Value {
        let list = u32::try_from(items.len()).map(|len| Slab::new(len, items));
        match list {
            Ok(Ok(list)) => Value::List(list),
            Ok(Err(items)) => Value::Array(Box::new(items)),
            Err(_) => unreachable!("no file has so many values"),
        }
    }
}

struct Seed<'p> {
    packer: Option<&'p mut Packer>,
    element: bool,
}

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<Value, D::Error> {
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Int(v))
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Value, E> {
        v.try_into()
            .map(Value::Int)
            .map_err(|_| E::custom("number out of range"))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Value::Float(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::Text(match self.packer {
            Some(packer) => packer.text(v),
            None => v.into(),
        }))
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut input: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = input.next_element_seed(Seed {
            packer: self.packer.as_deref_mut(),
            element: true,
        })? {
            items.push(item);
        }
        items.shrink_to_fit();
        Ok(Value::Array(Box::new(items)))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut input: A) -> Result<Value, A::Error> {
        let mut items: Vec<(Text, Value)> = Vec::new();
        while let Some(key) = input.next_key::<Cow<'_, str>>()? {
            let value = input.next_value_seed(Seed {
                packer: self.packer.as_deref_mut(),
                element: false,
            })?;
            let key = Text::from(&*key);
            match items.last() {
                Some((last, _)) if *last >= key => match Map::position(&items, key.as_str()) {
                    Ok(at) => items[at].1 = value,
                    Err(at) => items.insert(at, (key, value)),
                },
                _ => items.push((key, value)),
            }
        }
        Ok(Value::Object(Box::new(match self.packer {
            Some(packer) => packer.map(items, self.element),
            None => Map::Open(items),
        })))
    }
}

impl<'de> serde::Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_any(Seed {
            packer: None,
            element: false,
        })
    }
}

impl<'de> serde::Deserialize<'de> for Map {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let mut value = Value::deserialize(input)?;
        value.thaw();
        match value {
            Value::Object(map) => Ok(*map),
            _ => Err(D::Error::custom("not an object")),
        }
    }
}

impl serde::Serialize for Value {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Null => out.serialize_unit(),
            Value::Bool(b) => out.serialize_bool(*b),
            Value::Int(n) => out.serialize_i64(*n),
            Value::Float(n) => out.serialize_f64(*n),
            Value::Text(text) => out.serialize_str(text.as_str()),
            Value::Array(_) | Value::List(_) => {
                let items = self.as_array().unwrap_or_default();
                let mut seq = out.serialize_seq(Some(items.len()))?;
                for item in items.iter() {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Value::Object(_) | Value::Packed(_) => {
                let map = self.as_object().unwrap_or(Object::Open(&[]));
                let mut all = out.serialize_map(Some(map.len()))?;
                for (key, value) in map {
                    all.serialize_entry(key, value)?;
                }
                all.end()
            }
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| fmt::Error)?)
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Debug for Map {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl From<$t> for Value {
            fn from(n: $t) -> Self {
                Value::Int(n as i64)
            }
        }
        impl PartialEq<$t> for Value {
            fn eq(&self, other: &$t) -> bool {
                matches!(self, Value::Int(n) if i128::from(*n) == *other as i128)
            }
        }
    )*};
}
numbers!(i32, i64, u8, u16, u32, u64, usize);

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        // JSON has no other numbers.
        if n.is_finite() {
            Value::Float(n)
        } else {
            Value::Null
        }
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}
impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Value::Text(text.into())
    }
}
impl From<String> for Value {
    fn from(text: String) -> Self {
        text.as_str().into()
    }
}
impl From<Cow<'_, str>> for Value {
    fn from(text: Cow<'_, str>) -> Self {
        (&*text).into()
    }
}
impl From<Map> for Value {
    fn from(map: Map) -> Self {
        Value::Object(Box::new(map))
    }
}
impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(items: Vec<T>) -> Self {
        items.into_iter().collect()
    }
}
impl From<&[Value]> for Value {
    fn from(items: &[Value]) -> Self {
        items.to_vec().into()
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(item: Option<T>) -> Self {
        item.map_or(Value::Null, Into::into)
    }
}
impl<T: Into<Value>> FromIterator<T> for Value {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        Value::Array(Box::new(items.into_iter().map(Into::into).collect()))
    }
}

impl PartialEq<str> for Value {
    fn eq(&self, other: &str) -> bool {
        matches!(self, Value::Text(text) if text.as_bytes() == other.as_bytes())
    }
}
impl PartialEq<&str> for Value {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}
impl PartialEq<String> for Value {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}
impl PartialEq<bool> for Value {
    fn eq(&self, other: &bool) -> bool {
        self.as_bool() == Some(*other)
    }
}
impl PartialEq<f64> for Value {
    fn eq(&self, other: &f64) -> bool {
        self.as_f64() == Some(*other)
    }
}
macro_rules! mirrored {
    ($($t:ty),*) => {$(
        impl PartialEq<Value> for $t {
            fn eq(&self, other: &Value) -> bool {
                other == self
            }
        }
    )*};
}
macro_rules! referenced {
    ($($t:ty),*) => {$(
        impl PartialEq<$t> for &Value {
            fn eq(&self, other: &$t) -> bool {
                **self == *other
            }
        }
    )*};
}
referenced!(bool, i32, i64, u64, usize, str, String);
mirrored!(str, &str, String, bool, f64, i32, i64, u32, u64, usize);

/// What `json!` accepts between its brackets.
pub trait Json {
    fn json(&self) -> Value;
}

impl<T: Json + ?Sized> Json for &T {
    fn json(&self) -> Value {
        (**self).json()
    }
}
macro_rules! copied {
    ($($t:ty),*) => {$(
        impl Json for $t {
            fn json(&self) -> Value {
                (*self).into()
            }
        }
    )*};
}
copied!(bool, i32, i64, u8, u16, u32, u64, usize, f64);
macro_rules! cloned {
    ($($t:ty),*) => {$(
        impl Json for $t {
            fn json(&self) -> Value {
                self.clone().into()
            }
        }
    )*};
}
cloned!(Value, Map);
macro_rules! strings {
    ($($t:ty),*) => {$(
        impl Json for $t {
            fn json(&self) -> Value {
                let text: &str = self.as_ref();
                text.into()
            }
        }
    )*};
}
strings!(str, String, Cow<'_, str>, Arc<str>, Box<str>);

impl<T: Json> Json for Option<T> {
    fn json(&self) -> Value {
        self.as_ref().map_or(Value::Null, Json::json)
    }
}
impl<T: Json> Json for [T] {
    fn json(&self) -> Value {
        self.iter().map(Json::json).collect()
    }
}
impl<T: Json> Json for Vec<T> {
    fn json(&self) -> Value {
        self.as_slice().json()
    }
}
impl<T: Json, const N: usize> Json for [T; N] {
    fn json(&self) -> Value {
        self.as_slice().json()
    }
}
impl<T: Json> Json for BTreeSet<T> {
    fn json(&self) -> Value {
        self.iter().map(Json::json).collect()
    }
}
impl<K: AsRef<str>, V: Json> Json for BTreeMap<K, V> {
    fn json(&self) -> Value {
        let map: Map = self.iter().map(|(k, v)| (k, v.json())).collect();
        map.into()
    }
}
macro_rules! tuples {
    ($(($($t:ident $i:tt),*))*) => {$(
        impl<$($t: Json),*> Json for ($($t,)*) {
            fn json(&self) -> Value {
                [$(self.$i.json()),*].into_iter().collect()
            }
        }
    )*};
}
tuples!((A 0, B 1) (A 0, B 1, C 2) (A 0, B 1, C 2, D 3) (A 0, B 1, C 2, D 3, E 4) (A 0, B 1, C 2, D 3, E 4, F 5));

/// `serde_json::json!` for these values.
#[macro_export]
macro_rules! json {
    (@list $v:ident) => {};
    (@list $v:ident null $(, $($rest:tt)*)?) => {
        $v.push($crate::value::Value::Null);
        $($crate::json!(@list $v $($rest)*);)?
    };
    (@list $v:ident [$($item:tt)*] $(, $($rest:tt)*)?) => {
        $v.push($crate::json!([$($item)*]));
        $($crate::json!(@list $v $($rest)*);)?
    };
    (@list $v:ident {$($item:tt)*} $(, $($rest:tt)*)?) => {
        $v.push($crate::json!({$($item)*}));
        $($crate::json!(@list $v $($rest)*);)?
    };
    (@list $v:ident $item:expr $(, $($rest:tt)*)?) => {
        $v.push($crate::value::Json::json(&$item));
        $($crate::json!(@list $v $($rest)*);)?
    };
    (@map $m:ident) => {};
    (@map $m:ident $key:literal : null $(, $($rest:tt)*)?) => {
        $m.set($key, $crate::value::Value::Null);
        $($crate::json!(@map $m $($rest)*);)?
    };
    (@map $m:ident $key:literal : [$($item:tt)*] $(, $($rest:tt)*)?) => {
        $m.set($key, $crate::json!([$($item)*]));
        $($crate::json!(@map $m $($rest)*);)?
    };
    (@map $m:ident $key:literal : {$($item:tt)*} $(, $($rest:tt)*)?) => {
        $m.set($key, $crate::json!({$($item)*}));
        $($crate::json!(@map $m $($rest)*);)?
    };
    (@map $m:ident $key:literal : $item:expr $(, $($rest:tt)*)?) => {
        $m.set($key, $crate::value::Json::json(&$item));
        $($crate::json!(@map $m $($rest)*);)?
    };
    (null) => { $crate::value::Value::Null };
    ([]) => { $crate::value::Value::Array(Box::default()) };
    ([$($item:tt)+]) => {{
        let mut items = Vec::new();
        $crate::json!(@list items $($item)+);
        $crate::value::Value::Array(Box::new(items))
    }};
    ({}) => { $crate::value::Value::Object(Box::default()) };
    ({$($item:tt)+}) => {{
        let mut map = $crate::value::Map::new();
        $crate::json!(@map map $($item)+);
        $crate::value::Value::from(map)
    }};
    ($item:expr) => { $crate::value::Json::json(&$item) };
}
pub use crate::json;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_lookups_match_serde() {
        let text = r#"{"a":[{"id":"a long identifier","kind":"x","n":1},{"id":"a long identifier","kind":"é","n":-2}],"b":{"z":null,"é\n\"":0.9},"c":[],"d":{},"e":true,"f":1.0}"#;
        let plain: serde_json::Value = serde_json::from_str(text).unwrap();
        let open: Value = serde_json::from_str(text).unwrap();
        for value in [Value::parse(text).unwrap(), open.clone().packed(), open] {
            assert_eq!(value.to_string(), plain.to_string());
            assert_eq!(value["a"][1]["kind"], "é");
            assert_eq!(value["a"][1]["n"], -2);
            assert!(value["a"][1]["missing"].is_null() && value["a"][9]["id"].is_null());
            assert_eq!(value["b"]["é\n\""].as_f64(), Some(0.9));
        }
        assert!(Value::parse("{} x").is_err());
    }

    #[test]
    fn packed_values_share_and_stay_editable() {
        let list = json!([{"id":"a long identifier","n":1}, {"id":"a long identifier","n":2}]);
        let mut value = list.clone().packed();
        let shared = |v: &Value| match (&v[0]["id"], &v[1]["id"]) {
            (Value::Text(Text::Long(a)), Value::Text(Text::Long(b))) => Arc::ptr_eq(a, b),
            _ => false,
        };
        assert!(shared(&value) && !shared(&list));
        assert_eq!(value, list);
        value[0]["n"] = 7.into();
        value[1]["new"] = json!(["x", null, {"y": [1, 2]}]);
        assert_eq!(
            value.to_string(),
            r#"[{"id":"a long identifier","n":7},{"id":"a long identifier","n":2,"new":["x",null,{"y":[1,2]}]}]"#
        );
        assert_eq!(
            value[1].as_object_mut().unwrap().remove("n"),
            Some(2.into())
        );
        assert!(value[1].get("n").is_none());
    }

    #[test]
    fn objects_with_many_keys_find_each() {
        let map: Map = (0..300).map(|i| (format!("key{i}"), i)).collect();
        let value = json!([map]).packed();
        assert!((0..300).all(|i| value[0][format!("key{i}")] == i));
        assert!(value[0]["key300"].is_null());
    }
}
