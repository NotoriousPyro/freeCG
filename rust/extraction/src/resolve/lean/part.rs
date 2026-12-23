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
use crate::files::{Fast, FastMap, FastSet, Files};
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

    /// What to link after an edit, from the project `before` it. `seen` holds the edited
    /// files of which others can see a difference, also those that came or went. `None` if
    /// the edit reaches further than imports.
    pub fn plan(
        &self,
        before: &Self,
        edited: &BTreeSet<Arc<str>>,
        seen: &BTreeSet<Arc<str>>,
    ) -> Option<Plan> {
        // The fields of a structure are known by its name alone.
        let mut owners = FastSet::default();
        for path in seen {
            let brief = |project: &Self| Some(project.files[project.position(path)?].1.clone());
            let briefs = [brief(before), brief(self)].map(Option::unwrap_or_default);
            if briefs.iter().any(|own| own.global) {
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
        // Files that see something else than before, with all that see those.
        let mut open: Vec<usize> = seen.iter().filter_map(|path| self.position(path)).collect();
        if !owners.is_empty() {
            open.extend((0..self.files.len()).filter(|at| self.files[*at].1.any(&owners)));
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
        let mut only = vec![false; self.files.len()];
        if !open.is_empty() {
            let mut users: Vec<Vec<u32>> = vec![Vec::new(); self.files.len()];
            for (at, imports) in self.imports.iter().enumerate() {
                for import in imports.iter().flatten() {
                    users[import.file].push(at as u32);
                }
            }
            while let Some(at) = open.pop() {
                if !std::mem::replace(&mut only[at], true) {
                    open.extend(users[at].iter().map(|user| *user as usize));
                }
            }
        }
        for at in edited.iter().filter_map(|path| self.position(path)) {
            only[at] = true;
        }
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
        Some(Plan {
            only: paths(only),
            read: paths(read),
        })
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
    pub fn declares(&self, path: &str, asked: &Asked) -> bool {
        self.position(path)
            .is_some_and(|at| self.files[at].1.any(&asked.names))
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
