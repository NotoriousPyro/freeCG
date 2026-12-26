// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Link a few files of a large project as if all of them were read.
//!
//! A file sees only what it imports, directly or through others. So an edit changes the
//! links of the edited file, and of files that reach it if they can see a difference. To
//! link those takes only what they reach. Some facts hold for the whole project, such as
//! names that attributes make. Files with these are always read, and an edit of one is
//! left to the full way.

use super::{full, linked_imports, outer, Header, Import};
use crate::files::{Doc, Fast, FastMap, FastSet, Files};
use crate::resolve::{list, nodes};
use crate::value::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hasher;
use std::sync::Arc;

pub(super) fn hash(name: &str) -> u64 {
    let mut hash = Fast::default();
    hash.write(name.as_bytes());
    hash.write_usize(name.len());
    hash.finish()
}

/// What has to be known of every file. Names are hashes. Two with one hash only cause
/// more work.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brief {
    imports: Vec<(Box<str>, bool)>,
    prelude: bool,
    /// Has facts that files use without seeing it.
    global: bool,
    /// Full names of all declarations.
    names: Box<[u64]>,
    /// Full names of what has fields, each with a hash of them in order.
    owners: Box<[[u64; 2]]>,
}

impl Brief {
    /// `None` for a file that is not from the Lean extractor.
    pub fn of(file: &Value) -> Option<Self> {
        let lean = &file["lean"];
        lean.is_object().then_some(())?;
        let (mut names, mut owners) = (BTreeSet::new(), BTreeMap::new());
        for node in nodes(file) {
            let Some(name) = full(node) else { continue };
            if node["kind"] == "field" {
                let fields = owners.entry(hash(outer(&name).unwrap_or_default()));
                let fields: &mut u64 = fields.or_default();
                *fields = fields.rotate_left(5) ^ hash(&name);
            }
            if !matches!(node["kind"].as_str(), Some("file" | "import")) {
                names.insert(hash(&name));
            }
        }
        let others = list(&lean["others"]).filter_map(|other| other[0].as_str());
        names.extend(others.map(hash));
        let bracket = |n: &Value| n[0].as_str().is_some_and(|text| text.starts_with('['));
        let made = ["made", "longer", "hints"];
        Some(Self {
            imports: list(&lean["imports"])
                .map(|i| (i[0].as_str().unwrap_or_default().into(), i[1] == true))
                .collect(),
            prelude: lean["prelude"] == true,
            global: made.iter().any(|key| list(&lean[*key]).next().is_some())
                || list(&lean["notations"]).any(bracket),
            names: names.into_iter().collect(),
            owners: owners.into_iter().map(|(name, own)| [name, own]).collect(),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![u8::from(self.prelude) | u8::from(self.global) << 1];
        for count in [self.imports.len(), self.names.len(), self.owners.len()] {
            out.extend((count as u32).to_le_bytes());
        }
        for hash in self.names.iter().chain(self.owners.as_flattened()) {
            out.extend(hash.to_le_bytes());
        }
        for (name, public) in &self.imports {
            out.push(u8::from(*public));
            out.extend((name.len() as u32).to_le_bytes());
            out.extend(name.as_bytes());
        }
        out
    }

    pub fn decode(stored: &[u8]) -> Option<Self> {
        fn number(rest: &mut &[u8]) -> Option<usize> {
            let (number, after) = rest.split_first_chunk()?;
            *rest = after;
            Some(u32::from_le_bytes(*number) as usize)
        }
        fn hashes(rest: &mut &[u8], count: usize) -> Option<Box<[u64]>> {
            let (own, after) = rest.split_at_checked(count.checked_mul(8)?)?;
            *rest = after;
            let own = own.as_chunks::<8>().0.iter();
            Some(own.map(|hash| u64::from_le_bytes(*hash)).collect())
        }
        let (flags, mut rest) = stored.split_first()?;
        let rest = &mut rest;
        let [imports, names, owners] = [number(rest)?, number(rest)?, number(rest)?];
        let (names, owners) = (hashes(rest, names)?, hashes(rest, owners.checked_mul(2)?)?);
        let mut own = Vec::new();
        for _ in 0..imports {
            let (public, after) = rest.split_first()?;
            *rest = after;
            let len = number(rest)?;
            let (name, after) = rest.split_at_checked(len)?;
            *rest = after;
            own.push((std::str::from_utf8(name).ok()?.into(), *public == 1));
        }
        rest.is_empty().then_some(Self {
            imports: own,
            prelude: flags & 1 == 1,
            global: flags & 2 == 2,
            names,
            owners: owners.as_chunks().0.into(),
        })
    }

    fn any(&self, hashes: &FastSet<u64>) -> bool {
        !hashes.is_empty() && self.names.iter().any(|name| hashes.contains(name))
    }
}

/// All that another file can see of a file, without the lines and IDs.
pub fn face(file: &Value) -> Value {
    let places: FastMap<&str, usize> = nodes(file)
        .enumerate()
        .filter_map(|(i, n)| Some((n["id"].as_str()?, i)))
        .collect();
    let shown = nodes(file).map(|n| {
        let keys = ["kind", "name", "qualifiedName", "visibility", "language"];
        keys.map(|key| n[key].clone())
            .into_iter()
            .collect::<Value>()
    });
    let extends = list(&file["unresolvedReferences"])
        .filter(|site| site["referenceKind"] == "extends")
        .map(|site| {
            let of = site["fromNodeId"].as_str().and_then(|id| places.get(id));
            json!([of.copied(), site["context"], site["head"]])
        });
    json!([
        shown.collect::<Value>(),
        extends.collect::<Value>(),
        file["lean"]
    ])
}

/// The Lean files of a view in path order, with the files that each one imports.
#[derive(Clone, Default)]
pub struct Project {
    pub files: Vec<(Arc<str>, Arc<Brief>)>,
    imports: Arc<Vec<Vec<Option<Import>>>>,
}

/// What others can see of the edit of a file.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    /// More than that some declarations differ.
    pub whole: bool,
    /// Another list of `marks`.
    pub marks: bool,
}

/// Files that see an edit, by position.
pub struct Reach {
    /// Those that see other files than before.
    pub all: Vec<bool>,
    /// Those that see a changed declaration, if they look for its name.
    pub some: Vec<bool>,
}

/// Files that an edit asks for.
pub struct Plan {
    /// Those whose links can differ.
    pub only: BTreeSet<Arc<str>>,
    /// Those to read, with `only`.
    pub read: BTreeSet<Arc<str>>,
}

impl Project {
    pub fn new(files: Vec<(Arc<str>, Arc<Brief>)>) -> Self {
        let heads: Vec<_> = files
            .iter()
            .map(|(path, own)| Header {
                path,
                imports: own
                    .imports
                    .iter()
                    .map(|(name, public)| (&**name, *public))
                    .collect(),
                prelude: own.prelude,
            })
            .collect();
        let imports = Arc::new(linked_imports(&heads));
        Self { files, imports }
    }

    pub fn position(&self, path: &str) -> Option<usize> {
        self.files
            .binary_search_by(|(own, _)| (**own).cmp(path))
            .ok()
    }

    /// The project after some files changed, came or went.
    pub fn with(&self, changed: Vec<(Arc<str>, Option<Arc<Brief>>)>) -> Self {
        let same = |(path, brief): &(Arc<str>, Option<Arc<Brief>>)| {
            let old = self.position(path).map(|at| &self.files[at].1);
            let head = |b: &Brief| (b.imports.clone(), b.prelude);
            old.zip(brief.as_ref())
                .is_some_and(|(a, b)| head(a) == head(b))
        };
        if changed.iter().all(same) {
            let mut own = self.clone();
            for (path, brief) in changed {
                if let Some((at, brief)) = own.position(&path).zip(brief) {
                    own.files[at].1 = brief;
                }
            }
            return own;
        }
        let gone: BTreeSet<&str> = changed.iter().map(|(path, _)| &**path).collect();
        let kept = self
            .files
            .iter()
            .filter(|(path, _)| !gone.contains(&**path));
        let mut files: Vec<_> = kept.cloned().collect();
        files.extend(
            changed
                .iter()
                .filter_map(|(path, own)| Some((path.clone(), own.clone()?))),
        );
        files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Self::new(files)
    }

    /// Who sees an edit of the project `before` it. `seen` holds the edited files of which
    /// others can see a difference, also those that came or went. `None` if the edit reaches
    /// further than imports.
    pub fn reach(&self, before: &Self, seen: &BTreeMap<Arc<str>, Seen>) -> Option<Reach> {
        // The fields of a structure are known by its name alone.
        let mut owners = FastSet::default();
        for (path, edit) in seen {
            let brief = |project: &Self| Some(project.files[project.position(path)?].1.clone());
            let briefs = [brief(before), brief(self)].map(Option::unwrap_or_default);
            if edit.marks && briefs.iter().any(|own| own.global) {
                return None;
            }
            let [old, new] = briefs.each_ref().map(|own| &own.owners);
            for (one, other) in [(old, new), (new, old)] {
                owners.extend(
                    one.iter()
                        .filter(|own| !other.contains(own))
                        .map(|own| own[0]),
                );
            }
        }
        let place_of = |path: &Arc<str>| self.position(path);
        let whole = seen.iter().filter(|(_, edit)| edit.whole);
        let mut open: Vec<usize> = whole.filter_map(|(path, _)| place_of(path)).collect();
        let mut some: Vec<usize> = seen.keys().filter_map(place_of).collect();
        if !owners.is_empty() {
            some.extend((0..self.files.len()).filter(|at| self.files[*at].1.any(&owners)));
        }
        let place = |project: &Self, own: &Option<Import>| {
            own.as_ref()
                .map(|i| (project.files[i.file].0.clone(), i.public))
        };
        if !Arc::ptr_eq(&self.imports, &before.imports) {
            for (at, (path, _)) in self.files.iter().enumerate() {
                let old = before.position(path).map(|old| &before.imports[old]);
                let same = old.is_some_and(|old| {
                    old.len() == self.imports[at].len()
                        && old
                            .iter()
                            .zip(&self.imports[at])
                            .all(|(a, b)| place(before, a) == place(self, b))
                });
                if !same {
                    open.push(at);
                }
            }
        }
        let mut users: Vec<Vec<u32>> = vec![Vec::new(); self.files.len()];
        for (at, imports) in self.imports.iter().enumerate() {
            for import in imports.iter().flatten() {
                users[import.file].push(at as u32);
            }
        }
        let with_users = |mut open: Vec<usize>| {
            let mut found = vec![false; self.files.len()];
            while let Some(at) = open.pop() {
                if !std::mem::replace(&mut found[at], true) {
                    open.extend(users[at].iter().map(|user| *user as usize));
                }
            }
            found
        };
        Some(Reach {
            all: with_users(open),
            some: with_users(some),
        })
    }

    /// What to read to link these files.
    pub fn plan(&self, only: Vec<bool>) -> Plan {
        let mut read = vec![false; self.files.len()];
        let mut open: Vec<usize> = (0..only.len()).filter(|at| only[*at]).collect();
        while let Some(at) = open.pop() {
            if !std::mem::replace(&mut read[at], true) {
                open.extend(self.imports[at].iter().flatten().map(|import| import.file));
            }
        }
        for (read, (_, own)) in read.iter_mut().zip(&self.files) {
            *read |= own.global;
        }
        let paths = |of: Vec<bool>| {
            let all = self.files.iter().zip(of).filter(|(_, own)| *own);
            all.map(|((path, _), _)| path.clone()).collect()
        };
        Plan {
            only: paths(only),
            read: paths(read),
        }
    }

    /// Add the files that declare one of the names asked for. False if there are none.
    pub fn declaring(&self, asked: &Asked, read: &mut BTreeSet<Arc<str>>) -> bool {
        let before = read.len();
        let fields = |own: &Brief| own.owners.iter().any(|own| asked.owners.contains(&own[0]));
        let more = self
            .files
            .iter()
            .filter(|(_, own)| own.any(&asked.names) || fields(own));
        read.extend(more.map(|(path, _)| path.clone()));
        read.len() > before
    }

    /// Whether a file, as it is here, declares one of these names.
    pub fn declares(&self, at: usize, asked: &Asked) -> bool {
        self.files[at].1.any(&asked.names)
    }

    /// The task to link some of the files that were read.
    pub fn part(&self, files: &Files, only: &BTreeSet<Arc<str>>) -> Option<Part> {
        let mut imports = Vec::with_capacity(files.len());
        let mut own = Vec::new();
        for (i, (path, _)) in files.iter().enumerate() {
            let here = |import: &Option<Import>| {
                let import = import.as_ref()?;
                let file = files.position(&self.files[import.file].0)?;
                Some(Import {
                    file,
                    public: import.public,
                })
            };
            imports.push(
                self.imports[self.position(path)?]
                    .iter()
                    .map(here)
                    .collect(),
            );
            if only.contains(path) {
                own.push(i);
            }
        }
        Some(Part { only: own, imports })
    }
}

/// Names, as hashes, whose meaning depends on files that nobody has to import.
#[derive(Default)]
pub struct Asked {
    pub(super) names: FastSet<u64>,
    /// Names of what can have fields.
    pub(super) owners: FastSet<u64>,
}

/// Which of some Lean files to link. The imports come from the whole project.
pub struct Part {
    pub only: Vec<usize>,
    pub(in crate::resolve) imports: Vec<Vec<Option<Import>>>,
}

/// A word as it stands in a table of words. Two with one number only cause more work.
fn number(kind: &str, word: &str) -> u32 {
    let mut hash = Fast::default();
    hash.write(kind.as_bytes());
    hash.write(word.as_bytes());
    hash.write_usize(word.len());
    (hash.finish() >> 40) as u32
}

const OPEN: &str = "open ";

fn runs(text: &str) -> impl Iterator<Item = &str> {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '!' | '?');
    text.split(move |c| !word(c)).filter(|run| !run.is_empty())
}

/// The words of a text, and their starts up to each `_`, as an attribute can make `f_x`.
fn add_words(kind: &str, text: &str, out: &mut impl Extend<u32>) {
    for run in runs(text) {
        out.extend([number(kind, run)]);
        let ends = run.match_indices('_').filter(|(at, _)| *at > 0);
        out.extend(ends.map(|(at, _)| number(kind, &run[..at])));
    }
}

fn add_all(value: &Value, out: &mut impl Extend<u32>) {
    if let Some(text) = value.as_str() {
        add_words("", text, out);
    } else if let Some(all) = value.as_array() {
        all.iter().for_each(|value| add_all(value, out));
    } else if let Some(map) = value.as_object() {
        let own = |key: &str| matches!(key, "fromNodeId" | "filePath" | "language");
        let all = map.iter().filter(|(key, _)| !own(key));
        all.for_each(|(_, value)| add_all(value, out));
    }
}

fn add_context(context: &Value, out: &mut impl Extend<u32>) {
    for clause in list(&context[1]) {
        add_words(OPEN, clause[1].as_str().unwrap_or_default(), out);
        add_all(&clause[3], out);
    }
}

/// All words that links of a file can depend on. The last part of each name that is looked
/// up is one of them, or one of a declaration of another file that it goes through.
pub fn words(doc: &Doc) -> Vec<u8> {
    let mut all = Vec::new();
    let file = doc.value();
    add_all(&doc.uses(), &mut all);
    add_all(&file["unresolvedReferences"], &mut all);
    let lean = &file["lean"];
    for key in ["types", "notations", "exports", "made", "longer", "hints"] {
        add_all(&lean[key], &mut all);
    }
    list(&lean["contexts"]).for_each(|context| add_context(context, &mut all));
    all.sort_unstable();
    all.dedup();
    let mut out = Vec::with_capacity(all.len() * 2);
    let mut last = 0;
    for word in all {
        let mut step = word - last;
        last = word;
        while step > 0x7f {
            out.push(step as u8 | 0x80);
            step >>= 7;
        }
        out.push(step as u8);
    }
    out
}

/// Names that an edit gave another meaning.
#[derive(Default)]
pub struct Changed {
    words: BTreeSet<u32>,
    /// Full names, as hashes.
    names: FastSet<u64>,
}

/// What others can see of a declaration.
struct Shown {
    name: String,
    /// Also names that the compiler gives it.
    names: Vec<String>,
    facts: Value,
    words: BTreeSet<u32>,
    /// An attribute makes another declaration of it.
    made: bool,
}

/// By node.
fn shown(file: &Value) -> Vec<Shown> {
    let lean = &file["lean"];
    let context = |at: &Value| &lean["contexts"][at.as_u64().unwrap_or(u64::MAX) as usize];
    let mut out: Vec<_> = nodes(file)
        .map(|node| {
            let keys = ["kind", "name", "qualifiedName", "visibility", "language"];
            Shown {
                name: full(node).unwrap_or_default(),
                names: Vec::new(),
                facts: json!([keys.map(|key| node[key].clone()).to_vec()]),
                words: BTreeSet::new(),
                made: false,
            }
        })
        .collect();
    let mut add = |at: Option<usize>, own: &Value, place: &Value| {
        let Some(shown) = at.and_then(|at| out.get_mut(at)) else {
            return;
        };
        let place = context(place);
        add_all(own, &mut shown.words);
        add_context(place, &mut shown.words);
        if let Some(facts) = shown.facts.as_array_mut() {
            facts.push(json!([own, place]));
        }
    };
    for of in list(&lean["types"]) {
        let own = json!([of[1], of[2], of[3], of[5]]);
        add(of[0].as_u64().map(|at| at as usize), &own, &of[4]);
    }
    let places: FastMap<&str, usize> = nodes(file)
        .enumerate()
        .filter_map(|(i, n)| Some((n["id"].as_str()?, i)))
        .collect();
    let sites = list(&file["unresolvedReferences"]);
    for site in sites.filter(|site| site["referenceKind"] == "extends") {
        let of = site["fromNodeId"].as_str().and_then(|id| places.get(id));
        add(of.copied(), &json!([site["head"]]), &site["context"]);
    }
    for other in list(&lean["others"]) {
        let of = other[1].as_u64().and_then(|at| out.get_mut(at as usize));
        if let Some((shown, name)) = of.zip(other[0].as_str()) {
            shown.names.push(name.to_owned());
        }
    }
    for made in list(&lean["made"]) {
        let name = made[3].as_str();
        let of = |(at, shown): &(usize, &mut Shown)| match name {
            Some(name) => shown.name == name || shown.names.iter().any(|own| own == name),
            None => made[3].as_u64() == Some(*at as u64),
        };
        for (_, shown) in out.iter_mut().enumerate().filter(of) {
            shown.made = true;
        }
    }
    for shown in &mut out {
        if let Some(facts) = shown.facts.as_array_mut() {
            facts.push(json!(shown.names));
        }
    }
    out
}

fn is_space(shown: &Shown) -> bool {
    shown.facts[0][0] == "namespace"
}

/// Namespaces that a file adds to.
fn spaces(file: &Value, all: &[Shown]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |name: &str| {
        let mut around = Some(name);
        while let Some(name) = around.filter(|name| !name.is_empty()) {
            if !out.insert(name.to_owned()) {
                return;
            }
            around = outer(name);
        }
    };
    for shown in all {
        if is_space(shown) {
            add(&shown.name);
        }
        for name in shown.names.iter().chain([&shown.name]) {
            add(outer(name).unwrap_or_default());
        }
    }
    let exports = list(&file["lean"]["exports"]);
    exports.for_each(|export| add(export[0].as_str().unwrap_or_default()));
    out
}

/// Notations with the text of their contexts.
fn notations(file: &Value) -> Vec<Value> {
    let lean = &file["lean"];
    let own = |notation: &Value| {
        let at = notation[6].as_u64().unwrap_or(u64::MAX) as usize;
        let all: Vec<_> = (0..6).map(|i| notation[i].clone()).collect();
        json!([all, lean["contexts"][at]])
    };
    list(&lean["notations"]).map(own).collect()
}

/// Facts that files use without seeing where they are from.
pub fn marks(file: &Value) -> Value {
    let lean = &file["lean"];
    let of = |own: &Value| match own.as_u64() {
        Some(at) => json!([full(&file["nodes"][at as usize])]),
        None => own.clone(),
    };
    let made = list(&lean["made"]).map(|m| json!([m[0], m[1], m[2], of(&m[3])]));
    let longer = list(&lean["longer"]).map(|l| json!([l[0], of(&l[1]), l[2]]));
    let texts = list(&lean["notations"]).map(|n| &n[0]);
    let brackets = texts.filter(|text| text.as_str().is_some_and(|t| t.starts_with('[')));
    json!([
        made.collect::<Vec<_>>(),
        longer.collect::<Vec<_>>(),
        lean["hints"],
        brackets.cloned().collect::<Vec<_>>()
    ])
}

impl Changed {
    /// A declaration. `None` if what an attribute makes of it differs as well.
    fn add_shown(&mut self, shown: &Shown) -> Option<()> {
        for name in shown.names.iter().chain([&shown.name]) {
            self.add("", name)?;
            self.names.insert(hash(name));
        }
        (!shown.made).then_some(())
    }

    /// Whether one of these names differs.
    pub fn declares(&self, asked: &Asked) -> bool {
        !self.names.is_disjoint(&asked.names)
    }

    /// `None` for a name without a word.
    fn add(&mut self, kind: &str, name: &str) -> Option<()> {
        let last = name.rsplit('.').next().unwrap_or(name);
        self.words.insert(number(kind, runs(last).next()?));
        Some(())
    }

    /// Add the names that differ in an edited file. Returns the positions of the nodes that
    /// look the same before and after, or `None` if more than names differs.
    pub fn compare(&mut self, old: &Value, new: &Value) -> Option<Vec<(usize, usize)>> {
        const KNOWN: [&str; 11] = [
            "contexts",
            "exports",
            "hints",
            "imports",
            "longer",
            "made",
            "module",
            "notations",
            "others",
            "prelude",
            "types",
        ];
        for file in [old, new] {
            let mut keys = file["lean"].as_object()?.keys();
            keys.all(|key| KNOWN.contains(&key)).then_some(())?;
        }
        let flags = |file: &Value| ["module", "prelude"].map(|key| file["lean"][key] == true);
        if flags(old) != flags(new) || notations(old) != notations(new) {
            return None;
        }
        let sides = [shown(old), shown(new)];
        let by_name = |side: &'_ [Shown]| {
            let mut all: BTreeMap<(bool, String), Vec<usize>> = BTreeMap::new();
            for (at, shown) in side.iter().enumerate() {
                let key = (is_space(shown), shown.name.clone());
                all.entry(key).or_default().push(at);
            }
            all
        };
        let [before, after] = [by_name(&sides[0]), by_name(&sides[1])];
        let mut same = Vec::new();
        let names: BTreeSet<_> = before.keys().chain(after.keys()).collect();
        for key in names {
            let own = |all: &BTreeMap<_, Vec<usize>>| all.get(key).cloned().unwrap_or_default();
            let (a, b) = (own(&before), own(&after));
            let facts = |side: usize, at: &usize| &sides[side][*at].facts;
            if a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| facts(0, a) == facts(1, b)) {
                same.extend(a.into_iter().zip(b));
                continue;
            }
            // Those are not looked up by name.
            let own = a.iter().map(|at| &sides[0][*at]);
            for shown in own.chain(b.iter().map(|at| &sides[1][*at])) {
                let kind = shown.facts[0][0].as_str().unwrap_or_default();
                if matches!(kind, "file" | "import" | "namespace") {
                    continue;
                }
                self.add_shown(shown)?;
                if kind == "field" {
                    self.add("", outer(&shown.name)?)?;
                }
            }
        }
        let [was, is] = [spaces(old, &sides[0]), spaces(new, &sides[1])];
        for name in was.symmetric_difference(&is) {
            self.add("", name)?;
            self.add(OPEN, name)?;
        }
        let exports =
            |file: &Value| -> Vec<Value> { list(&file["lean"]["exports"]).cloned().collect() };
        let [was, is] = [exports(old), exports(new)];
        if was != is {
            for export in was.iter().chain(&is) {
                self.add("", export[2].as_str()?)?;
            }
        }
        Some(same)
    }

    pub fn join(&mut self, other: Self) {
        self.words.extend(other.words);
        self.names.extend(other.names);
    }

    /// Whether a file has one of the words, by its table.
    pub fn is_in(&self, table: &[u8]) -> bool {
        let (mut word, mut step, mut shift) = (0, 0, 0);
        for byte in table {
            step |= u32::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                word += step;
                if self.words.contains(&word) {
                    return true;
                }
                (step, shift) = (0, 0);
            }
        }
        false
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Add the declarations of a file whose types name one of the words. `None` if a
    /// notation does, or if an attribute makes another declaration of one.
    pub fn follow(&mut self, file: &Value) -> Option<()> {
        let all = shown(file);
        for notation in notations(file) {
            let mut words = BTreeSet::new();
            add_all(&notation[0], &mut words);
            add_context(&notation[1], &mut words);
            words.is_disjoint(&self.words).then_some(())?;
        }
        loop {
            let before = self.words.len();
            for shown in &all {
                if !shown.words.is_disjoint(&self.words) {
                    self.add_shown(shown)?;
                }
            }
            if self.words.len() == before {
                return Some(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(source: &str) -> Doc {
        let file = crate::lean::extract("A.lean", source, true).unwrap();
        Doc::decode(&Doc::encode(file)).unwrap()
    }

    /// Whether a user has to be linked again after an edit of what it uses.
    fn affects(old: &str, new: &str, user: &str) -> Option<bool> {
        let mut changed = Changed::default();
        changed.compare(doc(old).value(), doc(new).value())?;
        changed.follow(doc(new).value())?;
        Some(changed.is_in(&words(&doc(user))))
    }

    #[test]
    fn a_brief_comes_back_as_it_was() {
        let source = "import Lib.A\npublic import B\nstructure P where\n  x : Nat\n  y : Nat\n";
        let file = doc(source);
        let brief = Brief::of(file.value()).unwrap();
        assert_eq!((brief.imports.len(), brief.owners.len()), (2, 1));
        let stored = brief.encode();
        assert_eq!(Brief::decode(&stored), Some(brief));
        assert_eq!(Brief::decode(&stored[..stored.len() - 1]), None);
    }

    #[test]
    fn only_users_of_a_changed_name_see_it() {
        let old = "def f := 1\ndef g := 2\n";
        let user = "theorem u : f = f := by\n  simp [g]\n";
        let other = "theorem u : h = h := by\n  simp [k]\n";
        // Lines and values are not seen.
        assert_eq!(
            affects(old, "\ndef f := 1\ndef g := 3\n", user),
            Some(false)
        );
        for new in [
            "def f : Nat := 1\ndef g := 2\n",
            "def f := 1\n",
            "def f := 1\ndef g := 2\ndef g := 2\n",
            "private def f := 1\ndef g := 2\n",
        ] {
            assert_eq!(affects(old, new, user), Some(true), "{new}");
            assert_eq!(affects(old, new, other), Some(false), "{new}");
        }
        // `simps` can make `g_x`, and `open` finds a namespace.
        let new = "def f := 1\ndef g := 2\ndef N.g := 2\n";
        assert_eq!(
            affects(old, new, "theorem u : h := by simp [g_x]\n"),
            Some(true)
        );
        assert_eq!(
            affects(old, new, "open N\ntheorem u : h := t\n"),
            Some(true)
        );
        assert_eq!(
            affects(old, new, "open M\ntheorem u : h := t\n"),
            Some(false)
        );
        // Through a type.
        let old = "def A := Nat\ndef a : A := 1\n";
        let new = "def A := Int\ndef a : A := 1\n";
        assert_eq!(affects(old, new, "def u := a.succ\n"), Some(true));
        // A notation can be anywhere.
        assert_eq!(affects("", "infixl:65 \" +++ \" => f\n", user), None);
    }
}
