// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The decoded files of one snapshot, in path order. Snapshots share the files
//! that are equal in both, so an edit costs one new file and a list of pointers.
use crate::{
    resolve::Outline,
    spill::Spill,
    value::{flat::Flat, Value},
};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, OnceLock};

/// A fast hash for the short-lived maps of one resolution. Its keys come from the
/// indexed files, whose owner gains nothing by slowing down their own index.
#[derive(Clone, Copy, Default)]
pub struct Fast(u64);

impl Fast {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for Fast {
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.add(u64::from_le_bytes(*word));
        }
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(last));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.add(n.into());
    }
    fn write_u32(&mut self, n: u32) {
        self.add(n.into());
    }
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }
    fn finish(&self) -> u64 {
        // The table uses the low bits, which a multiplication mixes least.
        self.0 ^ (self.0 >> 32)
    }
}

pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<Fast>>;
pub type FastSet<K> = std::collections::HashSet<K, BuildHasherDefault<Fast>>;

/// Facts that few steps read, though they would take as much memory as the nodes.
const APART: [&str; 2] = ["uses", "edges"];
/// Facts that the checker of scripts reads where they lie. They are stored after `APART`.
const SCRIPT: &str = "script";

/// In a project of so many files, each file keeps up to so many bytes of them once
/// read. The next edit then takes about 5% less time.
const SMALL: (usize, usize) = (4096, 65536);

/// The stored form of facts.
#[derive(Clone)]
enum Stored {
    Here(Box<[u8]>),
    /// The place and the length there.
    There(Arc<Spill>, u64, usize),
}

impl Default for Stored {
    fn default() -> Self {
        Self::Here(Box::default())
    }
}

impl Stored {
    fn len(&self) -> usize {
        match self {
            Self::Here(bytes) => bytes.len(),
            Self::There(_, _, len) => *len,
        }
    }

    fn bytes(&self) -> Cow<'_, [u8]> {
        match self {
            Self::Here(bytes) => Cow::Borrowed(bytes),
            Self::There(spill, at, len) => Cow::Owned(spill.get(*at, *len)),
        }
    }

    fn read(&self) -> Value {
        // Whoever stored them checks that they came back as they were.
        Value::decode(&self.bytes()).unwrap_or_default()
    }

    /// On a full disk they stay in memory.
    fn of(bytes: &[u8], spill: Option<&Arc<Spill>>) -> Self {
        let spill = spill.filter(|_| !bytes.is_empty());
        let there = spill.and_then(|spill| Some((spill, spill.put(bytes).ok()?)));
        match there {
            Some((spill, at)) => Self::There(spill.clone(), at, bytes.len()),
            None => Self::Here(bytes.into()),
        }
    }
}

/// The stored form of a file that waits until all files are parsed. It takes far less
/// memory than the file, and leaves no gaps between what the parser needs for a moment.
pub struct Packed {
    apart: [Stored; 2],
    rest: Stored,
}

impl Packed {
    /// Parts of what `Doc::encode` made. The facts of `APART` stay in `spill`.
    pub fn new(stored: &[u8], spill: Option<&Arc<Spill>>) -> Option<Self> {
        let mut rest = stored;
        let [a, b] = [part(&mut rest)?, part(&mut rest)?];
        Some(Self {
            apart: [Stored::of(a, spill), Stored::of(b, spill)],
            rest: Stored::of(rest, spill),
        })
    }

    pub fn open(self) -> Option<Doc> {
        Doc::with(self.apart, &self.rest.bytes())
    }
}

/// Take the next part of what `Doc::encode` made.
fn part<'s>(rest: &mut &'s [u8]) -> Option<&'s [u8]> {
    let (len, after) = rest.split_first_chunk()?;
    let len = usize::try_from(u64::from_le_bytes(*len)).ok()?;
    let part;
    (part, *rest) = after.split_at_checked(len)?;
    Some(part)
}

/// One decoded file, with lookups that are made when they are first needed.
pub struct Doc {
    value: Value,
    /// The stored form of each of `APART`, unless the value has it.
    apart: [Stored; 2],
    /// Those of `apart` that were read, in a small project.
    read: [OnceLock<Value>; 2],
    /// `SCRIPT`, made from the value if that has it.
    script: OnceLock<Option<Arc<Flat>>>,
    outline: OnceLock<Outline>,
}

impl From<Value> for Doc {
    fn from(value: Value) -> Self {
        Self {
            value,
            apart: Default::default(),
            read: Default::default(),
            script: OnceLock::new(),
            outline: OnceLock::new(),
        }
    }
}

static NONE: Value = Value::Null;

fn ends_name(c: char) -> bool {
    c.is_whitespace() || "/\\\"'`<>()?#,;".contains(c)
}

/// The part of a path that a text names it by.
pub fn name_of(path: &str) -> &str {
    path.rsplit(ends_name).next().unwrap_or(path)
}

impl Doc {
    pub fn value(&self) -> &Value {
        &self.value
    }

    fn apart(&self, i: usize, keep: bool) -> Cow<'_, Value> {
        let read = || self.apart[i].read();
        match self.apart[i].len() {
            0 => {
                let map = self.value.as_object();
                Cow::Borrowed(map.and_then(|map| map.get(APART[i])).unwrap_or(&NONE))
            }
            size if keep && size <= SMALL.1 => Cow::Borrowed(self.read[i].get_or_init(read)),
            _ => Cow::Owned(read()),
        }
    }

    /// What `resolve::script::reader` wrote about the file.
    pub(crate) fn script(&self) -> Option<&Flat> {
        let made = || {
            let value = self.value.get(SCRIPT).filter(|v| !v.is_null())?;
            Flat::read(&value.encode()).map(Arc::new)
        };
        self.script.get_or_init(made).as_deref()
    }

    /// The `uses`, which `value` does not have.
    pub fn uses(&self) -> Cow<'_, Value> {
        self.apart(0, false)
    }

    /// Whether a text of the file is one of these names or has it as a word. Written
    /// comments do not count.
    pub fn names_any(&self, names: &BTreeSet<&str>) -> bool {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '$');
        self.any_text(&|text| {
            names.contains(text) || text.split(|c| !word(c)).any(|part| names.contains(part))
        })
    }

    /// The same for names in lower case, in a language that does not look at the case.
    pub fn names_any_case(&self, names: &BTreeSet<&str>) -> bool {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let has = |part: &str| match part.chars().any(char::is_uppercase) {
            true => names.contains(part.to_lowercase().as_str()),
            false => names.contains(part),
        };
        self.any_text(&|text| text.split(|c| !word(c)).any(has))
    }

    /// Whether this is so for a text or key of the file.
    fn any_text(&self, right: &dyn Fn(&str) -> bool) -> bool {
        fn any(value: &Value, right: &dyn Fn(&str) -> bool) -> bool {
            if let Some(text) = value.as_str() {
                return right(text);
            }
            if let Some(list) = value.as_array() {
                return list.iter().any(|value| any(value, right));
            }
            let map = value.as_object();
            map.is_some_and(|map| {
                let mut all = map.iter().filter(|(key, _)| *key != "docstring");
                all.any(|(key, value)| right(key) || any(value, right))
            })
        }
        any(&self.value, right)
            || (0..APART.len()).any(|i| any(&self.apart(i, false), right))
            || (self.script()).is_some_and(|script| any(&script.root().value(), right))
    }

    /// Whether a text of the file is a path that ends with one of these file names.
    pub fn names_file(&self, names: &BTreeSet<&str>) -> bool {
        let names: BTreeSet<&str> = names.iter().map(|name| name_of(name)).collect();
        self.each_name(&mut |name| names.contains(name))
    }

    /// Pass everything in the texts of the file that can be the name of a file, see
    /// `name_of`, until one is right.
    pub fn each_name(&self, right: &mut dyn FnMut(&str) -> bool) -> bool {
        fn any(value: &Value, right: &mut dyn FnMut(&str) -> bool) -> bool {
            if let Some(text) = value.as_str() {
                return text.split(ends_name).any(right);
            }
            if let Some(list) = value.as_array() {
                return list.iter().any(|value| any(value, right));
            }
            let map = value.as_object();
            map.is_some_and(|map| {
                map.iter()
                    .any(|(key, value)| right(key) || any(value, right))
            })
        }
        any(&self.value, right)
            || (0..APART.len()).any(|i| any(&self.apart(i, false), right))
            || (self.script()).is_some_and(|script| any(&script.root().value(), right))
    }

    /// The stored form of the facts of a file.
    pub fn encode(mut value: Value) -> Vec<u8> {
        let [uses, edges] = APART;
        let apart = [uses, edges, SCRIPT].map(|key| {
            let part = value.as_object_mut().and_then(|file| file.remove(key));
            part.map(|part| part.encode()).unwrap_or_default()
        });
        let mut out = Vec::new();
        for part in &apart {
            out.extend((part.len() as u64).to_le_bytes());
            out.extend(part);
        }
        out.extend(value.encode());
        out
    }

    /// Read what `encode` made. `None` if it is damaged.
    pub fn decode(stored: &[u8]) -> Option<Self> {
        let mut rest = stored;
        let [a, b] = [part(&mut rest)?, part(&mut rest)?];
        Self::with([a, b].map(|bytes| Stored::of(bytes, None)), rest)
    }

    /// `rest` is what follows the facts of `APART`.
    fn with(apart: [Stored; 2], mut rest: &[u8]) -> Option<Self> {
        let script = match part(&mut rest)? {
            [] => None,
            script => Some(Arc::new(Flat::read(script)?)),
        };
        Some(Self {
            apart,
            script: script.into(),
            ..Value::decode(rest)?.into()
        })
    }

    /// A Lean file without what the linker does not ask it for, which is half of it.
    /// Its nodes can no longer be stored, and `lean::slim` has changed its facts. The facts of `APART` go to `spill`.
    pub fn slim(&self, spill: Option<&Arc<Spill>>) -> Option<Self> {
        const KEEP: [&str; 9] = [
            "id",
            "kind",
            "name",
            "qualifiedName",
            "filePath",
            "language",
            "visibility",
            "startLine",
            "endLine",
        ];
        if !self.value["lean"].is_object() {
            return None;
        }
        let mut value = self.value.clone();
        for node in value["nodes"].as_array_mut().into_iter().flatten() {
            if let Some(node) = node.as_object_mut() {
                node.retain(|key, _| KEEP.contains(&key));
            }
        }
        crate::resolve::lean::slim::slim(&mut value["lean"]);
        let mut apart = self.apart.clone();
        for slot in &mut apart {
            if let (Some(_), Stored::Here(bytes)) = (spill, &*slot) {
                *slot = Stored::of(bytes, spill);
            }
        }
        // Its texts are in one piece with those that went.
        Some(Self {
            apart,
            script: self.script.clone(),
            ..Value::decode(&value.encode())?.into()
        })
    }

    /// The facts, to change them.
    pub fn value_mut(&mut self) -> &mut Value {
        self.outline = OnceLock::new();
        for (i, key) in APART.into_iter().enumerate() {
            if self.apart[i].len() > 0 {
                self.value[key] = self.apart(i, false).into_owned();
                self.apart[i] = Stored::default();
                self.read[i] = OnceLock::new();
            }
        }
        if let Some(script) = self.script.take().flatten() {
            self.value[SCRIPT] = script.root().value();
        }
        &mut self.value
    }

    pub(crate) fn outline(&self) -> &Outline {
        self.outline.get_or_init(|| Outline::new(&self.value))
    }
}

/// A file is found by its path or by the address of its value.
#[derive(Clone, Default)]
pub struct Files {
    list: Vec<(Arc<str>, Arc<Doc>)>,
    by: FastMap<Arc<str>, usize>,
    values: FastMap<usize, usize>,
    libraries: crate::jars::Set,
}

fn address(value: &Value) -> usize {
    std::ptr::from_ref(value).addr()
}

impl Files {
    pub fn new() -> Self {
        Self::default()
    }

    /// The jars that give types to Java, Kotlin and Scala.
    pub fn libraries(&self) -> &crate::jars::Set {
        &self.libraries
    }

    pub fn set_libraries(&mut self, libraries: crate::jars::Set) {
        self.libraries = libraries;
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn position(&self, path: &str) -> Option<usize> {
        self.by.get(path).copied()
    }

    /// The path and content at a position in path order.
    pub fn at(&self, position: usize) -> (&str, &Value) {
        let (path, doc) = &self.list[position];
        (path, &doc.value)
    }

    pub fn shared(&self, path: &str) -> Option<&Arc<Doc>> {
        Some(&self.list[self.position(path)?].1)
    }

    pub fn get(&self, path: &str) -> Option<&Value> {
        self.shared(path).map(|doc| &doc.value)
    }

    pub(crate) fn doc(&self, position: usize) -> &Doc {
        &self.list[position].1
    }

    /// Lookups within a file of this snapshot.
    pub(crate) fn outline(&self, file: &Value) -> &Outline {
        self.doc(self.values[&address(file)]).outline()
    }

    pub fn get_mut(&mut self, path: &str) -> Option<&mut Value> {
        let at = self.position(path)?;
        let old = &mut self.list[at].1;
        self.values.remove(&address(&old.value));
        if Arc::get_mut(old).is_none() {
            *old = Arc::new(Doc {
                apart: old.apart.clone(),
                script: old.script.clone(),
                ..old.value.clone().into()
            });
        }
        let doc = Arc::get_mut(old)?;
        self.values.insert(address(&doc.value), at);
        Some(doc.value_mut())
    }

    fn apart(&self, position: usize, i: usize) -> Cow<'_, Value> {
        self.doc(position).apart(i, self.len() <= SMALL.0)
    }

    /// What `resolve::script::reader` wrote about a file of this snapshot.
    pub(crate) fn script(&self, file: &Value) -> Option<&Flat> {
        self.doc(self.values[&address(file)]).script()
    }

    /// `uses` of the file at a position. A large project reads them for each call.
    pub(crate) fn uses(&self, position: usize) -> Cow<'_, Value> {
        self.apart(position, 0)
    }

    /// `edges` of the file at a position. A large project reads them for each call.
    pub fn edges(&self, position: usize) -> Cow<'_, Value> {
        self.apart(position, 1)
    }

    pub fn contains_key(&self, path: &str) -> bool {
        self.by.contains_key(path)
    }

    pub fn get_key_value(&self, path: &str) -> Option<(&str, &Value)> {
        Some(self.at(self.position(path)?))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> + Clone {
        self.list.iter().map(|(p, doc)| (&**p, &doc.value))
    }

    /// Files from a path onwards.
    pub fn starting(&self, path: &str) -> impl Iterator<Item = (&str, &Value)> {
        let start = self.list.partition_point(|(p, _)| **p < *path);
        self.list[start..].iter().map(|(p, doc)| (&**p, &doc.value))
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> + Clone {
        self.iter().map(|(p, _)| p)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> + Clone {
        self.iter().map(|(_, f)| f)
    }

    pub fn insert(&mut self, path: String, file: Value) {
        self.change([(path, Some(Arc::new(file.into())))]);
    }

    pub fn remove(&mut self, path: &str) {
        self.change([(path.to_owned(), None)]);
    }

    /// Fill the lookup by address.
    fn find(&mut self) {
        self.values.clear();
        let places = self.list.iter().enumerate();
        self.values
            .extend(places.map(|(i, (_, doc))| (address(&doc.value), i)));
    }

    /// Replace, add or remove files.
    pub fn change(&mut self, changes: impl IntoIterator<Item = (String, Option<Arc<Doc>>)>) {
        let mut moved = false;
        for (path, file) in changes {
            match (self.position(&path), file) {
                (Some(at), Some(file)) => {
                    self.values.remove(&address(&self.list[at].1.value));
                    self.values.insert(address(&file.value), at);
                    self.list[at].1 = file;
                }
                (None, Some(file)) => {
                    let path: Arc<str> = path.into();
                    self.by.insert(path.clone(), self.list.len());
                    self.list.push((path, file));
                    moved = true;
                }
                (Some(at), None) => {
                    self.by.remove(&*path);
                    self.list.swap_remove(at);
                    if let Some((path, _)) = self.list.get(at) {
                        self.by.insert(path.clone(), at);
                    }
                    moved = true;
                }
                (None, None) => {}
            }
        }
        if moved {
            self.list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            self.by.clear();
            let places = self.list.iter().enumerate();
            self.by.extend(places.map(|(i, (p, _))| (p.clone(), i)));
            self.find();
        }
    }
}

impl<P: Into<String>> FromIterator<(P, Value)> for Files {
    fn from_iter<I: IntoIterator<Item = (P, Value)>>(files: I) -> Self {
        files
            .into_iter()
            .map(|(p, f)| {
                // Tests read files as a project does, with some lists kept apart.
                #[cfg(test)]
                let doc = Doc::decode(&Doc::encode(f)).unwrap();
                #[cfg(not(test))]
                let doc = Doc::from(f);
                (p, Arc::new(doc))
            })
            .collect()
    }
}

impl<P: Into<String>> FromIterator<(P, Arc<Doc>)> for Files {
    fn from_iter<I: IntoIterator<Item = (P, Arc<Doc>)>>(files: I) -> Self {
        let mut out = Self::new();
        out.change(files.into_iter().map(|(p, f)| (p.into(), Some(f))));
        out
    }
}

impl Extend<(String, Value)> for Files {
    fn extend<I: IntoIterator<Item = (String, Value)>>(&mut self, files: I) {
        self.change(
            files
                .into_iter()
                .map(|(p, f)| (p, Some(Arc::new(f.into())))),
        );
    }
}

impl<const N: usize> From<[(String, Value); N]> for Files {
    fn from(files: [(String, Value); N]) -> Self {
        files.into_iter().collect()
    }
}

impl std::ops::Index<&str> for Files {
    type Output = Value;
    fn index(&self, path: &str) -> &Value {
        self.get(path).expect("an indexed file")
    }
}

impl IntoIterator for Files {
    type Item = (String, Value);
    type IntoIter = Box<dyn Iterator<Item = Self::Item>>;
    fn into_iter(self) -> Self::IntoIter {
        let own = |(p, doc): (Arc<str>, Arc<Doc>)| (p.to_string(), doc.value.clone());
        Box::new(self.list.into_iter().map(own))
    }
}

impl<'f> IntoIterator for &'f Files {
    type Item = (&'f str, &'f Value);
    type IntoIter = Box<dyn Iterator<Item = Self::Item> + 'f>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl serde::Serialize for Files {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.collect_map(self.iter())
    }
}

impl<'de> serde::Deserialize<'de> for Files {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let files = std::collections::BTreeMap::<String, Value>::deserialize(input)?;
        Ok(files.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    #[test]
    fn facts_kept_apart_come_back_for_a_change() {
        let whole = json!({"nodes": [{"id": "a"}], "uses": [{"at": ["a", 1, 2]}], "edges": []});
        let stored = Doc::encode(whole.clone());
        let doc = Arc::new(Doc::decode(&stored).unwrap());
        assert!(doc.value()["uses"].is_null() && doc.value()["edges"].is_null());
        let mut files: Files = [("a", doc.clone()), ("b", doc)].into_iter().collect();
        assert_eq!(*files.uses(0), whole["uses"]);
        assert_eq!(*files.edges(0), whole["edges"]);
        assert_eq!(*files.get_mut("a").unwrap(), whole);
        assert_eq!(*files.uses(0), whole["uses"]);
        assert!(files["b"]["uses"].is_null());
        assert!(Doc::decode(&stored[..stored.len() - 1]).is_none());
        assert!(Doc::decode(&[]).is_none());
    }

    #[test]
    fn a_slim_lean_file_has_the_same_links() {
        let text = |i: usize| match i {
            1 => "section\nopen C\ntheorem c : t = t := rfl\nend\n".to_owned(),
            _ => format!("theorem x{i} : t = t := rfl\n"),
        };
        let body: String = (0..4).map(text).collect();
        let last = format!("namespace A\ndef t := 1\nend A\nnamespace C\nend C\nopen A\n{body}");
        let read = |path: &str, text: &str| {
            let own = crate::local::Extractor::Native;
            own.extract_for_resolution(path, "lean", text).unwrap()
        };
        let doc = Doc::from(read("a.lean", &last));
        let slim = doc.slim(None).unwrap();
        assert_ne!(doc.value()["lean"], slim.value()["lean"]);
        let links = |doc: Doc| {
            let files: Files = [("a.lean", Arc::new(doc))].into_iter().collect();
            crate::resolve::links(&files).edges
        };
        let found = links(slim);
        assert!(found.iter().map(|part| part.len()).sum::<usize>() > 3);
        assert_eq!(found, links(doc));
    }

    #[test]
    fn a_path_names_a_file_and_a_word_does_not() {
        let stored = Doc::encode(
            json!({"nodes": [{"name": "main", "signature": "main b.lean.old"}],
            "uses": [{"at": "read('../x/A.b.lean')"}, "my file.lean"]}),
        );
        let doc = Doc::decode(&stored).unwrap();
        let has = |name: &str| doc.names_file(&[name].into());
        assert!(has("A.b.lean") && has("my file.lean"));
        assert!(!has("b.lean") && !has("main.lean"));
    }

    #[test]
    fn changes_keep_path_order_and_share_the_rest() {
        let mut files: Files = ["b", "a", "d", "c"]
            .map(|p| (p, Value::from(p)))
            .into_iter()
            .collect();
        let before = files.clone();
        files.change([
            ("a".into(), None),
            ("e".into(), Some(Arc::new(Value::from("e").into()))),
            ("c".into(), Some(Arc::new(Value::from("new").into()))),
            ("0".into(), Some(Arc::new(Value::from("0").into()))),
            ("gone".into(), None),
        ]);
        let all: Vec<_> = files
            .iter()
            .map(|(p, f)| (p, f.as_str().unwrap()))
            .collect();
        assert_eq!(
            all,
            [("0", "0"), ("b", "b"), ("c", "new"), ("d", "d"), ("e", "e")]
        );
        assert!(files
            .iter()
            .enumerate()
            .all(|(i, (p, _))| files.position(p) == Some(i)));
        assert!(Arc::ptr_eq(
            files.shared("d").unwrap(),
            before.shared("d").unwrap()
        ));
        assert_eq!(before.keys().collect::<Vec<_>>(), ["a", "b", "c", "d"]);
    }
}
