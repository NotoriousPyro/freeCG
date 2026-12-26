// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! C, C++ and Objective-C names, types and calls, resolved through includes.
//!
//! `facts` reads each file once and stores scopes, declarations and typed
//! expressions. `Index` answers what a name denotes in the files that the file of
//! the site includes. A call follows the visible declaration to its definition,
//! which can be in another translation unit. Whatever the facts leave open stays
//! unresolved: several matching definitions, unknown receivers, names that a
//! visible macro replaces and names that only a library declares.

use super::table::Table;
use super::{nodes, ranked, unique, Files, Hit, Names, Resolver};
use crate::files::{Fast, FastMap, FastSet};
use crate::parallel;
use crate::value::Value;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

mod branches;
mod dialect;
pub(super) mod face;
mod facts;
pub(super) mod includes;
mod known;
mod prepare;
#[cfg(test)]
mod tests;
pub(super) mod tokens;
pub(crate) use dialect::plain;
pub(crate) use facts::annotate;
pub(crate) use prepare::{later_cpp, prepare};

/// Limits aliases and base classes.
const MAX_DEPTH: usize = 16;
/// Limits nested type evaluation, which uses the stack.
const MAX_NESTING: usize = 48;

/// (file, row) in one of the tables of `file["cc"]`.
type Id = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    Prim(String),
    Class(Id, Vec<Ty>),
    Enum(Id),
    Ptr(Box<Ty>),
    Const(Box<Ty>),
    /// Function that returns a type.
    Fn(Box<Ty>),
    /// Last segment of a name that the project does not declare.
    Ext(String, Vec<Ty>),
    /// Parameter of the template in a scope.
    Param(Id, String),
}

/// What a name denotes.
#[derive(Clone, Debug)]
enum Res {
    Space(String),
    Class(Id),
    Enum(Id),
    /// Several definitions are alternatives of one name.
    Alias(Vec<Id>),
    Param(Id, String),
    /// Functions, prototypes, variables and fields, with the arguments of their class.
    Values(Vec<Id>, Vec<Ty>, Option<Id>),
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Type,
    Tag,
    Value,
}

/// How an argument converts to a parameter.
enum Fit {
    Cost(u8),
    /// Not known.
    Open,
    Never,
}

#[derive(Default)]
struct Known<'a> {
    /// Full name of the namespace of a scope, and whether it is anonymous.
    spaces: Vec<Option<(String, bool)>>,
    /// Declarations in classes, functions and blocks: scope -> name.
    inner: OnceLock<Inner<'a>>,
}

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    content: &'a Value,
    /// See `File::nodes`.
    nodes: OnceLock<Placed<'a>>,
    root: Option<&'a Value>,
    /// Included files by the name in the directive.
    includes: FastMap<&'a str, usize>,
    known: Known<'a>,
}

/// Nodes by line and column.
type Placed<'a> = FastMap<(u64, u64), Vec<&'a Value>>;

/// Declarations by scope and name.
type Inner<'a> = FastMap<usize, FastMap<&'a str, Vec<Id>>>;

impl<'a> File<'a> {
    /// Few files are asked for theirs after an edit.
    fn nodes(&self) -> &Placed<'a> {
        self.nodes.get_or_init(|| {
            let mut found = Placed::default();
            let own = nodes(self.content);
            for node in own.filter(|n| !matches!(n["kind"].as_str(), Some("import" | "file"))) {
                if let (Some(line), Some(column)) =
                    (node["startLine"].as_u64(), node["startColumn"].as_u64())
                {
                    found.entry((line, column)).or_default().push(node);
                }
            }
            found
        })
    }

    /// Whether a declaration is a function with a qualified name.
    fn outside(&self, def: &Value) -> bool {
        def["k"] == "fn" && !self.facts["scopes"][number(&def["o"])]["q"].is_null()
    }

    /// What is in no namespace. `file` is the number of this file.
    fn inner(&self, file: usize) -> &Inner<'a> {
        self.known.inner.get_or_init(|| {
            let mut inner = Inner::default();
            for (row, def) in rows(&self.facts["defs"]).enumerate() {
                let scope = number(&def["s"]);
                if self.known.spaces[scope].is_none() && !self.outside(def) {
                    let names = inner.entry(scope).or_default();
                    names.entry(text(&def["n"])).or_default().push((file, row));
                }
            }
            for list in inner.values_mut().flat_map(HashMap::values_mut) {
                without_windows(list, |(_, row)| &self.facts["defs"][row]);
            }
            inner
        })
    }
}

/// Declarations by full name, in parts that threads fill.
#[derive(Default)]
struct Global<'a>(Vec<Part<'a>>);

#[derive(Default)]
struct Part<'a> {
    all: FastMap<Cow<'a, str>, Vec<Id>>,
    /// The classes among them that have a body.
    classes: FastMap<Cow<'a, str>, Vec<Id>>,
}

const PARTS: usize = 32;

fn part(name: &str) -> usize {
    let mut hash = Fast::default();
    name.hash(&mut hash);
    // The maps use the other bits.
    (hash.finish() >> 40) as usize % PARTS
}

impl Global<'_> {
    fn get(&self, name: &str) -> Option<&Vec<Id>> {
        self.0.get(part(name))?.all.get(name)
    }

    fn classes(&self, name: &str) -> Option<&Vec<Id>> {
        self.0.get(part(name))?.classes.get(name)
    }
}

/// A declaration in a namespace.
struct Named<'a> {
    part: usize,
    name: Cow<'a, str>,
    row: usize,
    /// Whether it is only for Windows.
    windows: bool,
    /// Whether it is a class with a body.
    class: bool,
}

/// What a file declares for others.
#[derive(Default)]
struct Shared<'a> {
    /// Ordered by part.
    global: Vec<Named<'a>>,
    outside: Vec<(&'a str, usize)>,
    takers: Vec<(String, usize)>,
    spaces: FastSet<String>,
    declared: Vec<&'a str>,
}

type Reach = Arc<includes::Set>;

/// Definitions outside of their class or namespace, by it.
#[derive(Default)]
struct Outside {
    classes: HashMap<Id, Vec<Id>>,
    spaces: HashMap<String, Vec<Id>>,
}

/// Functions that an operator can mean.
struct Operands {
    /// Whether the left side is constant.
    fixed: Option<bool>,
    class: Option<Id>,
    /// All members of the class, and its arguments.
    own: Vec<Id>,
    args: Vec<Ty>,
    /// Those that can take the values.
    inside: Vec<Id>,
    outside: Vec<Id>,
}

/// What the project declares.
#[derive(Default)]
pub(super) struct Tables<'a> {
    files: Vec<File<'a>>,
    paths: FastMap<&'a str, usize>,
    includes: includes::Includes,
    /// Declarations in namespaces.
    global: Global<'a>,
    spaces: FastSet<String>,
    /// Functions defined with a qualified name, by last name.
    outside: FastMap<&'a str, Vec<Id>>,
    /// Scopes that take names from others, by namespace, in order.
    takers: FastMap<String, Vec<Id>>,
    macros: Table<'a, Vec<(usize, Option<&'a str>)>>,
    /// Macros that open namespaces.
    openers: Table<'a, Vec<(usize, &'a str)>>,
    /// The declared names among those that macros stand for.
    declared: FastSet<&'a str>,
}

/// Results that a thread found, `K` for what.
struct Memo<K, V> {
    /// With how much deeper than the question the search went.
    known: HashMap<K, (V, usize)>,
    /// Those that the limit cut short, which depend on the nesting of the question.
    cut: HashMap<(K, usize), V>,
    /// Those that met themselves, until the file is done. `None` while it is searched.
    passing: HashMap<K, Option<V>>,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self {
            known: HashMap::new(),
            cut: HashMap::new(),
            passing: HashMap::new(),
        }
    }
}

/// What one thread found out.
#[derive(Default)]
pub(super) struct State<'a> {
    by_owner: RefCell<Memo<&'a str, Rc<Outside>>>,
    /// The last file whose includes were asked for.
    reach: RefCell<Option<(usize, Reach)>>,
    types: RefCell<Memo<Id, Ty>>,
    owners: RefCell<Memo<Id, Option<Res>>>,
    definitions: RefCell<Memo<Id, Option<Id>>>,
    nesting: Cell<usize>,
    /// The deepest nesting that was asked for.
    deepest: Cell<usize>,
    /// Whether the limit was met.
    limited: Cell<bool>,
    file: Cell<Option<usize>>,
}

/// A result does not depend on what was asked before in other files. One that met
/// itself is known only until the end of the file.
pub(super) type Index<'a> = Resolver<Tables<'a>, State<'a>>;

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn join(directory: &str, name: &str) -> Option<String> {
    let mut parts: Vec<_> = directory.split('/').filter(|p| !p.is_empty()).collect();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn header(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, end)| end.starts_with(['h', 'H', 'i', 't']))
}

fn within(space: &str, name: &str) -> String {
    if space.is_empty() {
        name.to_owned()
    } else {
        format!("{space}::{name}")
    }
}

/// Those of one file in a list in the order of files.
fn of_file(list: &[Id], file: usize) -> &[Id] {
    let start = list.partition_point(|id| id.0 < file);
    let len = list[start..].partition_point(|id| id.0 == file);
    &list[start..start + len]
}

/// Those of some files in a list in the order of files.
fn among(list: &[Id], reach: &includes::Set) -> Vec<Id> {
    // The smaller side decides what it costs.
    if reach.len() < list.len() / 16 {
        let found = reach.iter().flat_map(|file| of_file(list, file));
        return found.copied().collect();
    }
    let seen = list.iter().filter(|id| reach.contains(id.0));
    seen.copied().collect()
}

/// Library types are those of 64-bit Unix, so its declarations count and not those of Windows.
fn without_windows<'a>(list: &mut Vec<Id>, def: impl Fn(Id) -> &'a Value) {
    if !list.iter().any(|id| def(*id)["win"] == true) {
        return;
    }
    let own: Vec<_> = list.iter().map(|id| def(*id)).collect();
    list.retain(|id| {
        let def = def(*id);
        let same = |d: &&Value| d["win"] != true && d["k"] == def["k"] && d["sg"] == def["sg"];
        def["win"] != true || !own.iter().any(same)
    });
}

/// There are many lists, which one thread takes long to free.
impl Drop for Tables<'_> {
    fn drop(&mut self) {
        parallel::map_owned(std::mem::take(&mut self.global.0), |_, part| drop(part));
        self.macros.clear();
    }
}

impl<'a> Tables<'a> {
    fn new(files: &'a Files) -> Self {
        let mut tables = Self::default();
        let positions: Vec<_> = (0..files.len()).collect();
        let found = parallel::map(&positions, |position| {
            let (path, file) = files.at(*position);
            let facts = &file["cc"];
            if !facts.is_object() {
                return None;
            }
            Some(File {
                path,
                facts,
                content: file,
                nodes: OnceLock::new(),
                root: nodes(file).find(|n| n["kind"] == "file"),
                includes: FastMap::default(),
                known: Known::default(),
            })
        });
        tables.files = found.into_iter().flatten().collect();
        let paths = tables.files.iter().map(|file| file.path);
        tables.paths = paths.zip(0..).collect();
        tables.link(files);
        let number = |path: &str| tables.paths.get(path).copied();
        tables.macros = Table::gather(
            files,
            |at, content, emit| {
                let Some(own) = number(files.at(at).0) else {
                    return;
                };
                for entry in rows(&content["cc"]["macros"]) {
                    emit(text(&entry[0]), (own, entry[1].as_str()));
                }
            },
            |list: &mut Vec<_>, entry| list.push(entry),
        );
        tables.openers = Table::gather(
            files,
            |at, content, emit| {
                let Some(own) = number(files.at(at).0) else {
                    return;
                };
                for entry in rows(&content["cc"]["openers"]) {
                    emit(text(&entry[0]), (own, text(&entry[1])));
                }
            },
            |list: &mut Vec<_>, entry| list.push(entry),
        );
        tables
    }

    /// Enter what the files declare.
    fn enter(&mut self, found: Vec<(Known<'a>, Shared<'a>)>) {
        let mut shared = Vec::with_capacity(found.len());
        for (file, (known, own)) in found.into_iter().enumerate() {
            self.files[file].known = known;
            shared.push(own);
        }
        let files = &self.files;
        let def = |(file, row): Id| &files[file].facts["defs"][row];
        let parts: Vec<_> = (0..PARTS).collect();
        let parts = parallel::map(&parts, |number| {
            let of = |own: &Shared<'a>| {
                let first = own.global.partition_point(|own| own.part < *number);
                let len = own.global[first..].partition_point(|own| own.part == *number);
                first..first + len
            };
            let ranges: Vec<_> = shared.iter().map(of).collect();
            let mut part = Part::default();
            part.all
                .reserve(ranges.iter().map(ExactSizeIterator::len).sum());
            let mut windows = FastSet::default();
            for (file, (own, range)) in shared.iter().zip(ranges).enumerate() {
                for own in &own.global[range] {
                    let id = (file, own.row);
                    match part.all.get_mut(&own.name) {
                        Some(list) => list.push(id),
                        None => _ = part.all.insert(own.name.clone(), vec![id]),
                    }
                    if own.windows {
                        windows.insert(&own.name);
                    }
                    if own.class {
                        part.classes.entry(own.name.clone()).or_default().push(id);
                    }
                }
            }
            for name in windows {
                let list = part.all.get_mut(name).expect("a declaration");
                without_windows(list, def);
                let kept = |id: &Id| list.contains(id);
                if let Some(classes) = part.classes.get_mut(name) {
                    classes.retain(kept);
                    if classes.is_empty() {
                        part.classes.remove(name);
                    }
                }
            }
            part
        });
        self.global = Global(parts);
        for (file, own) in shared.into_iter().enumerate() {
            for (name, row) in own.outside {
                self.outside.entry(name).or_default().push((file, row));
            }
            for (space, row) in own.takers {
                self.takers.entry(space).or_default().push((file, row));
            }
            self.spaces.extend(own.spaces);
            self.declared.extend(own.declared);
        }
    }

    /// Declarations in a class, function or block by name.
    fn inner(&self, (file, scope): Id) -> Option<&FastMap<&'a str, Vec<Id>>> {
        self.files[file].inner(file).get(&scope)
    }

    /// Find the files that directives include.
    fn link(&mut self, files: &'a Files) {
        let mut by_name: FastMap<&str, Vec<usize>> = FastMap::default();
        for (number, file) in self.files.iter().enumerate() {
            let name = file.path.rsplit('/').next().unwrap_or_default();
            by_name.entry(name).or_default().push(number);
        }
        let found = parallel::map(&self.files, |file| {
            let mut found = FastMap::default();
            for import in nodes(&files[file.path]).filter(|n| n["kind"] == "import") {
                let Some(spec) = import["name"].as_str() else {
                    continue;
                };
                let quoted = import["signature"]
                    .as_str()
                    .is_some_and(|s| s.contains('"'));
                if let Some(target) = self.included(file.path, spec, quoted, &by_name) {
                    found.insert(spec, target);
                }
            }
            found
        });
        for (file, includes) in self.files.iter_mut().zip(found) {
            file.includes = includes;
        }
        let targets = self.files.iter().map(|file| file.includes.values());
        let targets: Vec<Vec<usize>> = targets.map(|own| own.copied().collect()).collect();
        self.includes = includes::Includes::new(&targets);
    }

    fn included(
        &self,
        path: &str,
        spec: &str,
        quoted: bool,
        by_name: &FastMap<&str, Vec<usize>>,
    ) -> Option<usize> {
        let own = directory(path);
        let find = |path: &str| self.paths.get(path).copied();
        if quoted {
            if let Some(found) = join(own, spec).and_then(|p| find(&p)) {
                return Some(found);
            }
        }
        if known::header(spec) {
            return None;
        }
        // Include directories are not in the snapshot. Usual ones come first,
        // from the nearest directory outwards.
        let mut base = own;
        loop {
            let places = ["", "include", "inc", "src", "lib"];
            let mut near = places
                .iter()
                .filter_map(|dir| find(&join(&join(base, dir)?, spec)?))
                .filter(|&f| self.files[f].path != path);
            if let Some(found) = near.next() {
                return near.all(|other| other == found).then_some(found);
            }
            if base.is_empty() {
                break;
            }
            base = directory(base);
        }
        let tail = format!(
            "/{}",
            spec.trim_start_matches("./").trim_start_matches("../")
        );
        let name = spec.rsplit('/').next()?;
        let candidates: Vec<_> = by_name
            .get(name)?
            .iter()
            .copied()
            .filter(|&f| self.files[f].path.ends_with(&tail) && self.files[f].path != path)
            .collect();
        if let [only] = candidates[..] {
            return Some(only);
        }
        // A sibling component is more likely than a copy elsewhere.
        let shared = |f: usize| {
            let other = directory(self.files[f].path);
            own.split('/')
                .zip(other.split('/'))
                .take_while(|(a, b)| a == b)
                .count()
        };
        let best = candidates
            .iter()
            .map(|&f| shared(f))
            .max()
            .filter(|&n| n > 0)?;
        unique(candidates.into_iter().filter(|&f| shared(f) == best))
    }
}

impl<'a> Index<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let tables = Arc::new(Tables::new(files));
        let renamed = Table::gather(
            files,
            |_, content, emit| {
                let macros = rows(&content["cc"]["macros"]);
                macros.for_each(|entry| entry[1].as_str().into_iter().for_each(|to| emit(to, ())));
            },
            |(), ()| (),
        );
        let numbers: Vec<_> = (0..tables.files.len()).collect();
        let index = || Self::over(tables.clone());
        let found = parallel::map_with(&numbers, index, |own, file| own.read(*file, &renamed));
        let mut index = Self::over(tables);
        index.enter(found);
        index
    }

    /// The declarations of a file. `renamed` has the names that macros stand for.
    fn read(&self, file: usize, renamed: &Table<'a, ()>) -> (Known<'a>, Shared<'a>) {
        let facts = self.files[file].facts;
        let mut shared = Shared::default();
        let mut spaces: Vec<Option<(String, bool)>> = Vec::new();
        for scope in rows(&facts["scopes"]) {
            let outer = if spaces.is_empty() {
                Some((String::new(), false))
            } else {
                spaces[number(&scope["p"])].clone()
            };
            spaces.push(match text(&scope["k"]) {
                "file" => outer,
                "ns" => outer.map(|(space, hidden)| {
                    if let Some(by) = scope["by"].as_str() {
                        let path = self.opened(file, by);
                        // The library also declares what a project adds to `std`.
                        let path = path.filter(|path| !path.is_empty() && path != "std");
                        return match path {
                            Some(path) => (within(&space, &path), hidden),
                            None => (space, hidden),
                        };
                    }
                    let name = text(&scope["n"]);
                    if name.is_empty() || scope["inline"] == true {
                        (space, hidden || name.is_empty())
                    } else {
                        (within(&space, name), hidden)
                    }
                }),
                _ => None,
            });
        }
        for (space, _) in spaces.iter().flatten() {
            let mut space = space.as_str();
            while !space.is_empty() && shared.spaces.insert(space.to_owned()) {
                space = space.rsplit_once("::").map_or("", |(outer, _)| outer);
            }
        }
        for (row, def) in rows(&facts["defs"]).enumerate() {
            let (scope, name) = (number(&def["s"]), text(&def["n"]));
            if renamed.contains_key(name) {
                shared.declared.push(name);
            }
            if self.files[file].outside(def) {
                shared.outside.push((name, row));
            } else if let Some((space, _)) = &spaces[scope] {
                let name = match space.as_str() {
                    "" => Cow::Borrowed(name),
                    space => within(space, name).into(),
                };
                shared.global.push(Named {
                    part: part(&name),
                    name,
                    row,
                    windows: def["win"] == true,
                    class: def["k"] == "class" && def["special"] != true,
                });
            }
        }
        shared.global.sort_by_key(|own| own.part);
        for (row, scope) in rows(&facts["scopes"]).enumerate() {
            let takes = ["use", "with", "short"]
                .iter()
                .any(|key| !scope[*key].is_null());
            if let Some((space, _)) = spaces[row].as_ref().filter(|_| takes) {
                shared.takers.push((space.clone(), row));
            }
        }
        let inner = OnceLock::new();
        (Known { spaces, inner }, shared)
    }

    /// Path of the namespace that a macro opens in a file.
    fn opened(&self, from: usize, name: &str) -> Option<String> {
        let reach = self.reach(from);
        let path = unique(
            self.openers
                .get(name)?
                .iter()
                .filter(|(file, _)| reach.contains(*file))
                .map(|&(_, path)| path)
                .collect::<HashSet<_>>()
                .into_iter(),
        )?;
        let parts = path.split("::").map(|part| {
            let renames = self.macros.get(part).into_iter().flatten();
            let renames = renames.filter(|(file, _)| reach.contains(*file));
            match renames.map(|&(_, to)| to).collect::<HashSet<_>>() {
                all if all.is_empty() => Some(part),
                all => unique(all.into_iter()).flatten(),
            }
        });
        Some(parts.collect::<Option<Vec<_>>>()?.join("::"))
    }

    fn def(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["defs"][row]
    }

    fn scope(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["scopes"][row]
    }

    /// Files that a file includes, directly or not, and itself.
    fn reach(&self, file: usize) -> Reach {
        let mut last = self.state.reach.borrow_mut();
        if let Some((_, found)) = last.as_ref().filter(|(of, _)| *of == file) {
            return found.clone();
        }
        let found = self.includes.reach(file);
        *last = Some((file, found.clone()));
        found
    }

    /// A result from before, or what `run` finds. While that runs it is `open`.
    fn remember<K: Copy + Eq + Hash, V: Clone>(
        &self,
        memo: &RefCell<Memo<K, V>>,
        key: K,
        open: V,
        run: impl FnOnce() -> V,
    ) -> V {
        let state = &self.state;
        let nesting = state.nesting.get();
        let deepest = state.deepest.get();
        {
            let memo = memo.borrow();
            if let Some((found, more)) = memo.known.get(&key) {
                // Otherwise the limit would have cut it short here.
                if nesting + more <= MAX_NESTING {
                    state.deepest.set(deepest.max(nesting + more));
                    return found.clone();
                }
            }
            if let Some(found) = memo.passing.get(&key) {
                self.cyclic.set(true);
                return found.clone().unwrap_or(open);
            }
            if let Some(found) = memo.cut.get(&(key, nesting)) {
                state.limited.set(true);
                return found.clone();
            }
        }
        memo.borrow_mut().passing.insert(key, None);
        state.deepest.set(nesting);
        let limited = state.limited.replace(false);
        let (found, cyclic) = self.watched(run);
        let cut = state.limited.get();
        let own = found.clone();
        let mut memo = memo.borrow_mut();
        if cyclic {
            memo.passing.insert(key, Some(own));
        } else {
            memo.passing.remove(&key);
            if cut {
                memo.cut.insert((key, nesting), own);
            } else {
                let more = state.deepest.get() - nesting;
                memo.known.insert(key, (own, more));
            }
        }
        state.deepest.set(deepest.max(state.deepest.get()));
        state.limited.set(limited || cut);
        found
    }

    /// Whether the limit cuts a search short here.
    fn too_deep(&self) -> bool {
        let nesting = self.state.nesting.get();
        self.state
            .deepest
            .set(self.state.deepest.get().max(nesting));
        let cut = nesting > MAX_NESTING;
        self.state.limited.set(self.state.limited.get() || cut);
        cut
    }

    /// Forget what met itself in another file.
    fn begin(&self, file: usize) {
        if self.state.file.replace(Some(file)) != Some(file) {
            self.state.by_owner.borrow_mut().passing.clear();
            self.state.types.borrow_mut().passing.clear();
            self.state.owners.borrow_mut().passing.clear();
            self.state.definitions.borrow_mut().passing.clear();
        }
    }

    // Names

    /// Pick what a list of declarations of one name means.
    fn denote(&self, list: &[Id], want: Want, args: &[Ty], owner: Option<Id>) -> Option<Res> {
        let kinds: Vec<_> = list.iter().map(|&id| text(&self.def(id)["k"])).collect();
        let of = |own: &[&str]| -> Vec<Id> {
            let all = list.iter().zip(&kinds);
            all.filter(|(_, kind)| own.contains(kind))
                .map(|(id, _)| *id)
                .collect()
        };
        let values = of(&["fn", "proto", "var", "field", "item"]);
        if want == Want::Value && !values.is_empty() {
            return Some(Res::Values(values, args.to_vec(), owner));
        }
        let aliases = of(&["alias"]);
        if want != Want::Tag && !aliases.is_empty() {
            return Some(Res::Alias(aliases));
        }
        let mut classes = of(&["class", "enum"]);
        classes.retain(|&id| self.def(id)["special"] != true);
        match classes[..] {
            [id] if self.def(id)["k"] == "enum" => return Some(Res::Enum(id)),
            [id] => return Some(Res::Class(id)),
            [] => {}
            _ => return None,
        }
        // Only declared here. The definition can be anywhere if it is unique.
        let id = *of(&["fwd"]).first()?;
        let scope = number(&self.def(id)["s"]);
        let name = text(&self.def(id)["n"]);
        let list: &[Id] = match &self.files[id.0].known.spaces[scope] {
            Some((space, _)) => self.global.classes(&within(space, name))?,
            None => {
                // `struct Class::Inner {` outside of its class.
                let class = (id.0, number(&self.scope((id.0, scope))["d"]));
                let end = format!("::{name}");
                return unique(
                    self.global
                        .0.iter()
.flat_map(|part| &part.all)
                        .filter(|(full, _)| full.ends_with(&end))
                        .flat_map(|(_, list)| list.iter().copied())
                        .filter(|&d| {
                            let full = text(&self.def(d)["n"]);
                            self.def(d)["k"] == "class"
                                && full.rsplit_once("::").is_some_and(|(outer, _)| {
                                    matches!(self.path((d.0, number(&self.def(d)["s"])), outer, Want::Type),
                                        Some(Res::Class(c)) if c == class)
                                })
                        }),
                )
                .map(Res::Class);
            }
        };
        let found = |all: bool| {
            unique(
                list.iter()
                    .copied()
                    .filter(|&d| all || d.0 == id.0 || header(self.files[d.0].path)),
            )
        };
        // Other files cannot see a class of a source file.
        found(false).or_else(|| found(true)).map(Res::Class)
    }

    /// Declarations of a full name that a file can see.
    fn seen(&self, from: usize, full: &str, wide: bool) -> Vec<Id> {
        let Some(list) = self.global.get(full) else {
            return Vec::new();
        };
        if list.iter().all(|id| id.0 == from) {
            return list.clone();
        }
        let reach = if wide {
            self.includes.context(from)
        } else {
            self.reach(from)
        };
        among(list, &reach)
    }

    fn in_space(
        &self,
        from: usize,
        space: &str,
        name: &str,
        want: Want,
        depth: usize,
    ) -> Option<Res> {
        let full = within(space, name);
        for wide in [false, true] {
            let list = self.seen(from, &full, wide);
            if !list.is_empty() {
                if let Some(found) = self.denote(&list, want, &[], None) {
                    return Some(found);
                }
                if want != Want::Value {
                    return None;
                }
            }
        }
        if self.spaces.contains(&full) {
            return Some(Res::Space(full));
        }
        // Names that a namespace takes from another one.
        if depth < 4 {
            let takers = self.takers.get(space).map_or(&[][..], Vec::as_slice);
            let takers = match space {
                "" => of_file(takers, from).to_vec(),
                _ => among(takers, &self.reach(from)),
            };
            for scope in takers {
                if let Some(found) = self.taken(scope, from, name, want, depth) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// Names that using declarations bring into a scope.
    fn taken(&self, scope: Id, from: usize, name: &str, want: Want, depth: usize) -> Option<Res> {
        let entry = self.scope(scope);
        let at = |path: &str| {
            let outer = (scope.0, number(&entry["p"]));
            let start = if scope.1 == 0 { scope } else { outer };
            (start, path.trim_start_matches("::").to_owned())
        };
        for short in rows(&entry["short"]).filter(|s| s[0] == name) {
            let (_, path) = at(text(&short[1]));
            if self.spaces.contains(&path) {
                return Some(Res::Space(path));
            }
        }
        for path in rows(&entry["with"]).map(text) {
            if let Some((outer, last)) = path.rsplit_once("::") {
                if last == name {
                    let (start, outer) = at(outer);
                    let outer = self.space_from(start, &outer)?;
                    return self.in_space(from, &outer, name, want, depth + 1);
                }
            }
        }
        for path in rows(&entry["use"]).map(text) {
            let (start, path) = at(path);
            if let Some(space) = self.space_from(start, &path) {
                if let Some(found) = self.in_space(from, &space, name, want, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// Full name of a namespace as written in a scope.
    fn space_from(&self, (file, scope): Id, path: &str) -> Option<String> {
        let mut scope = scope;
        let own = loop {
            match &self.files[file].known.spaces[scope] {
                Some((space, _)) => break space.as_str(),
                None => scope = number(&self.scope((file, scope))["p"]),
            }
        };
        let mut outer = own;
        loop {
            let full = within(outer, path);
            if self.spaces.contains(&full) {
                return Some(full);
            }
            if outer.is_empty() {
                return None;
            }
            outer = outer.rsplit_once("::").map_or("", |(o, _)| o);
        }
    }

    /// Unqualified lookup from the innermost scope outwards.
    fn lookup(&self, start: Id, name: &str, want: Want) -> Option<Res> {
        let (file, mut at) = start;
        for _ in 0..200 {
            let scope = self.scope((file, at));
            if want != Want::Value && rows(&scope["gen"]).any(|g| g == name) {
                return Some(Res::Param((file, at), name.to_owned()));
            }
            if let Some((space, _)) = &self.files[file].known.spaces[at] {
                return self.outwards(file, space, name, want);
            }
            if scope["k"] == "class" {
                let class = (file, number(&scope["d"]));
                if let Some(found) = self.in_class(class, &[], name, want, 0) {
                    return Some(found);
                }
            } else {
                if let Some(list) = self.inner((file, at)).and_then(|names| names.get(name)) {
                    return self.denote(list, want, &[], None);
                }
                if let Some(found) = self.taken((file, at), file, name, want, 0) {
                    return Some(found);
                }
                if scope["q"].is_string() {
                    let def = (file, number(&scope["d"]));
                    match self.owner(def) {
                        Some(Res::Class(class)) => {
                            // The class can be nested, and in another file.
                            let mut class = class;
                            for _ in 0..MAX_DEPTH {
                                if let Some(found) = self.in_class(class, &[], name, want, 0) {
                                    return Some(found);
                                }
                                let outer = number(&self.def(class)["s"]);
                                match &self.files[class.0].known.spaces[outer] {
                                    Some((space, _)) => {
                                        let space = space.clone();
                                        if let Some(found) = self.outwards(file, &space, name, want)
                                        {
                                            return Some(found);
                                        }
                                        break;
                                    }
                                    None => {
                                        class =
                                            (class.0, number(&self.scope((class.0, outer))["d"]))
                                    }
                                }
                            }
                        }
                        Some(Res::Space(space)) => {
                            if let Some(found) = self.outwards(file, &space, name, want) {
                                return Some(found);
                            }
                        }
                        _ => {}
                    }
                }
            }
            at = number(&scope["p"]);
        }
        None
    }

    fn outwards(&self, from: usize, space: &str, name: &str, want: Want) -> Option<Res> {
        let mut outer = space;
        loop {
            if let Some(found) = self.in_space(from, outer, name, want, 0) {
                return Some(found);
            }
            if outer.is_empty() {
                return None;
            }
            outer = outer.rsplit_once("::").map_or("", |(o, _)| o);
        }
    }

    /// Class or namespace that qualifies a function definition.
    fn owner(&self, def: Id) -> Option<Res> {
        self.remember(&self.state.owners, def, None, || {
            let own = self.scope((def.0, number(&self.def(def)["o"])));
            let outer = (def.0, number(&own["p"]));
            match self.path(outer, text(&own["q"]), Want::Type) {
                Some(Res::Alias(list)) => match self.aliased(&list) {
                    Ty::Class(id, _) => Some(Res::Class(id)),
                    _ => None,
                },
                other => other,
            }
        })
    }

    /// Functions with a name that are defined outside of their class or namespace.
    fn outside(&self, name: &str) -> Rc<Outside> {
        let Some((name, list)) = self.outside.get_key_value(name) else {
            return Rc::default();
        };
        self.remember(&self.state.by_owner, *name, Rc::default(), || {
            let mut found = Outside::default();
            for &def in list {
                match self.owner(def) {
                    Some(Res::Class(class)) => found.classes.entry(class).or_default().push(def),
                    Some(Res::Space(space)) => found.spaces.entry(space).or_default().push(def),
                    _ => {}
                }
            }
            Rc::new(found)
        })
    }

    /// Resolve `a::b::name` as written in a scope.
    fn path(&self, scope: Id, path: &str, want: Want) -> Option<Res> {
        let absolute = path.starts_with("::");
        let mut parts = path.split("::").filter(|p| !p.is_empty()).peekable();
        let mut first = true;
        let mut found: Option<Res> = absolute.then(|| Res::Space(String::new()));
        while let Some(part) = parts.next() {
            let want = if parts.peek().is_some() {
                Want::Type
            } else {
                want
            };
            found = Some(if std::mem::take(&mut first) && !absolute {
                self.lookup(scope, part, want)?
            } else {
                self.member(scope.0, found?, part, want)?
            });
        }
        found
    }

    fn member(&self, from: usize, outer: Res, name: &str, want: Want) -> Option<Res> {
        match outer {
            Res::Space(space) => self.in_space(from, &space, name, want, 0),
            Res::Class(class) => self.in_class(class, &[], name, want, 0),
            Res::Alias(list) => match self.aliased(&list) {
                Ty::Class(class, args) => self.in_class(class, &args, name, want, 0),
                Ty::Enum(id) => self.enumerator(id, name),
                _ => None,
            },
            Res::Enum(id) if want == Want::Value => self.enumerator(id, name),
            _ => None,
        }
    }

    /// `Color::Red`. The names of an enum are entered in the scope around it.
    fn enumerator(&self, id: Id, name: &str) -> Option<Res> {
        let scope = number(&self.def(id)["s"]);
        let list = match &self.files[id.0].known.spaces[scope] {
            Some((space, _)) => self.global.get(&within(space, name)),
            None => self.inner((id.0, scope))?.get(name),
        };
        let own = |&&item: &&Id| {
            let def = self.def(item);
            def["k"] == "item" && self.ty((item.0, number(&def["t"]))) == Ty::Enum(id)
        };
        let item = *list?.iter().find(own)?;
        Some(Res::Values(vec![item], vec![], None))
    }

    /// A member of a class or of its bases.
    fn in_class(
        &self,
        class: Id,
        args: &[Ty],
        name: &str,
        want: Want,
        depth: usize,
    ) -> Option<Res> {
        let def = self.def(class);
        let own = text(&def["n"]).rsplit("::").next().unwrap_or_default();
        let scope = (class.0, number(&def["o"]));
        if want != Want::Value && own == name && def["special"] != true {
            return Some(Res::Class(class));
        }
        if want != Want::Value && rows(&self.scope(scope)["gen"]).any(|g| g == name) {
            return Some(Res::Param(scope, name.to_owned()));
        }
        let mut found = self
            .inner(scope)
            .and_then(|names| names.get(name))
            .and_then(|list| self.denote(list, want, args, Some(class)));
        if own == name && want == Want::Value {
            // `Shape(1)` inside Shape constructs one.
            return Some(Res::Class(class));
        }
        if depth > MAX_DEPTH {
            return found;
        }
        let inherited =
            rows(&self.scope(scope)["with"]).any(|w| text(w).rsplit("::").next() == Some(name));
        if found.is_some() && !inherited {
            return found;
        }
        for base in rows(&def["b"]) {
            let Ty::Class(base, own) = self.bind(self.ty((class.0, number(base))), class, args)
            else {
                continue;
            };
            if base == class {
                continue;
            }
            let Some(next) = self.in_class(base, &own, name, want, depth + 1) else {
                continue;
            };
            if matches!(next, Res::Class(id) if id == base) && want == Want::Value {
                found = found.or(Some(next));
                continue;
            }
            found = match (found, next) {
                (None, next) => Some(next),
                (Some(Res::Values(mut a, args, owner)), Res::Values(b, ..)) => {
                    // Two bases with one name are ambiguous, unless `using` joins them.
                    if !inherited && a.iter().any(|id| !b.contains(id)) {
                        return None;
                    }
                    a.extend(b);
                    Some(Res::Values(a, args, owner))
                }
                (found, _) => found,
            };
        }
        found
    }

    // Types

    fn aliased(&self, list: &[Id]) -> Ty {
        let one = |id: Id| self.ty((id.0, number(&self.def(id)["t"])));
        let first = one(list[0]);
        if list[1..].iter().all(|&id| one(id) == first) {
            first
        } else {
            Ty::Unknown
        }
    }

    fn ty(&self, id: Id) -> Ty {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        if self.too_deep() {
            return Ty::Unknown;
        }
        self.remember(&self.state.types, id, Ty::Unknown, || {
            self.state.nesting.set(self.state.nesting.get() + 1);
            let ty = self.compute(id).unwrap_or(Ty::Unknown);
            self.state.nesting.set(self.state.nesting.get() - 1);
            ty
        })
    }

    fn compute(&self, (file, row): Id) -> Option<Ty> {
        let facts = self.files[file].facts;
        let entry = &facts["exprs"][row];
        let at = |n: usize| self.ty((file, number(&entry[n])));
        let list = |n: usize| -> Vec<Ty> {
            rows(&entry[n])
                .map(|r| self.ty((file, number(r))))
                .collect()
        };
        Some(match text(&entry[0]) {
            "X" => Ty::Prim(known::primitive(text(&entry[1])).into()),
            "P" | "&" => Ty::Ptr(Box::new(at(1))),
            "C" => constant(at(1)),
            "F" => Ty::Fn(Box::new(at(1))),
            "auto" => match at(1) {
                Ty::Const(inner) => *inner,
                other => other,
            },
            "D" => {
                let id = (file, number(&entry[1]));
                if self.def(id)["k"] == "enum" {
                    Ty::Enum(id)
                } else {
                    Ty::Class(id, vec![])
                }
            }
            "T" => {
                let scope = (file, number(&entry[1]));
                let path = text(&entry[2]);
                let want = if entry[4] == 1 { Want::Tag } else { Want::Type };
                match self.path(scope, path, want) {
                    Some(Res::Class(id)) => Ty::Class(id, list(3)),
                    Some(Res::Enum(id)) => Ty::Enum(id),
                    Some(Res::Alias(aliases)) => {
                        // Parameters of an alias template belong to its own block.
                        let ty = self.aliased(&aliases);
                        self.aliased_arguments(&aliases, ty, &list(3))
                    }
                    Some(Res::Param(scope, name)) => Ty::Param(scope, name),
                    _ => {
                        let name = path.rsplit("::").next()?;
                        if let Some(name) = known::integer(name) {
                            return Some(Ty::Prim(name.into()));
                        }
                        if let Some(outer) = entry[5].as_u64() {
                            // `std::vector<T>::iterator` and the like.
                            if let Ty::Ext(own, args) = bare(self.ty((file, outer as usize))) {
                                if let Some(element) = known::element(&own, &args, false) {
                                    return Some(Ty::Ext("iterator!".into(), vec![element]));
                                }
                            }
                        }
                        if name == "basic_string" {
                            return Some(Ty::Ext("string".into(), vec![]));
                        }
                        Ty::Ext(name.to_owned(), list(3))
                    }
                }
            }
            "this" => self.this((file, number(&entry[1])))?,
            "I" => match self.path((file, number(&entry[1])), text(&entry[2]), Want::Value)? {
                Res::Values(ids, args, _) => {
                    let ty = self.value_type(&ids, &args)?;
                    let def = self.def(ids[0]);
                    let member = def["k"] == "field" && def["st"] != true && def["mu"] != true;
                    if member && self.fixed((file, number(&entry[1]))) == Some(true) {
                        constant(ty)
                    } else {
                        ty
                    }
                }
                _ => return None,
            },
            "V" => at(1),
            "M" => {
                let object = self.object(at(1), entry[3] == true)?;
                let name = text(&entry[2]);
                let fixed = matches!(object, Ty::Const(_));
                let ty = match bare(object) {
                    Ty::Class(class, args) => {
                        match self.in_class(class, &args, name, Want::Value, 0)? {
                            Res::Values(ids, args, _) => self.value_type(&ids, &args)?,
                            _ => return None,
                        }
                    }
                    Ty::Ext(own, args) => known::field(&own, &args, name)?,
                    _ => return None,
                };
                if fixed {
                    constant(ty)
                } else {
                    ty
                }
            }
            "K" => self.result((file, row))?,
            "*" => self.pointee(at(1))?,
            "R" => at(1),
            "[]" => match at(1) {
                Ty::Ptr(inner) => *inner,
                Ty::Const(inner) if matches!(*inner, Ty::Ptr(_)) => self.pointee(*inner)?,
                other => self
                    .indexed(&other, (file, &entry[2]))
                    .or_else(|| self.operator(&other, "operator[]"))
                    .or_else(|| match bare(other) {
                        Ty::Ext(name, args) => known::element(&name, &args, true),
                        _ => None,
                    })?,
            },
            "E" => match at(1) {
                Ty::Ptr(inner) => *inner,
                other => {
                    let fixed = matches!(other, Ty::Const(_));
                    let element = match bare(other.clone()) {
                        Ty::Ext(name, args) => known::element(&name, &args, false)?,
                        Ty::Class(..) => {
                            let begin = self.operator(&other, "begin")?;
                            self.pointee(begin)?
                        }
                        _ => return None,
                    };
                    if fixed {
                        constant(element)
                    } else {
                        element
                    }
                }
            },
            "O" => match bare(at(1)) {
                Ty::Ext(name, args) if matches!(name.as_str(), "pair" | "tuple") => {
                    args.get(number(&entry[2])).cloned()?
                }
                _ => return None,
            },
            "?" => match at(1) {
                Ty::Unknown => at(2),
                Ty::Prim(p) if matches!(p.as_str(), "null" | "zero") => at(2),
                other => other,
            },
            "u" => match bare(at(1)) {
                Ty::Prim(own) => Ty::Prim(known::arithmetic(&own, "int").into()),
                Ty::Class(..) => {
                    let name = format!("operator{}", text(&entry[2]));
                    let scope = (file, number(&entry[3]));
                    self.applied(scope, &name, &[(file, number(&entry[1]))])?
                }
                _ => return None,
            },
            "b" => {
                let (left, right) = (at(2), at(3));
                let operator = text(&entry[1]);
                match (bare(left.clone()), bare(right.clone())) {
                    (ty @ Ty::Ptr(_), other) if !matches!(other, Ty::Ptr(_)) => ty,
                    (Ty::Prim(a), Ty::Prim(b)) => Ty::Prim(known::arithmetic(&a, &b).into()),
                    (Ty::Ext(name, args), _) if known::string(&name) => Ty::Ext(name, args),
                    (Ty::Ext(name, args), _)
                        if known::stream(&name) && matches!(operator, "<<" | ">>") =>
                    {
                        Ty::Ext(name, args)
                    }
                    (Ty::Class(..) | Ty::Enum(_), _) | (_, Ty::Class(..) | Ty::Enum(_)) => {
                        let name = format!("operator{operator}");
                        let at = [2, 3].map(|n| (file, number(&entry[n])));
                        self.applied((file, number(&entry[4])), &name, &at)?
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// Type of `this` in a scope.
    fn this(&self, (file, mut scope): Id) -> Option<Ty> {
        let mut fixed = false;
        let pointer = |class: Id, fixed: bool| {
            let class = Ty::Class(class, vec![]);
            Some(Ty::Ptr(Box::new(if fixed {
                constant(class)
            } else {
                class
            })))
        };
        loop {
            let own = self.scope((file, scope));
            if own["k"] == "class" {
                return pointer((file, number(&own["d"])), fixed);
            }
            if own["k"] == "fn" && own["d"].is_u64() {
                let def = (file, number(&own["d"]));
                fixed = self.def(def)["c"] == true;
                if own["q"].is_string() {
                    let Some(Res::Class(class)) = self.owner(def) else {
                        return None;
                    };
                    return pointer(class, fixed);
                }
            }
            if scope == 0 {
                return None;
            }
            scope = number(&own["p"]);
        }
    }

    /// Whether an unqualified call selects const methods.
    fn fixed(&self, scope: Id) -> Option<bool> {
        match self.this(scope)? {
            Ty::Ptr(class) => Some(matches!(*class, Ty::Const(_))),
            _ => None,
        }
    }

    /// Replace the parameters of an alias template.
    fn aliased_arguments(&self, aliases: &[Id], ty: Ty, args: &[Ty]) -> Ty {
        if args.is_empty() {
            return ty;
        }
        let id = aliases[0];
        let entry = &self.files[id.0].facts["exprs"][number(&self.def(id)["t"])];
        if entry[0] != "T" {
            return ty;
        }
        let scope = (id.0, number(&entry[1]));
        self.replace(ty, scope, args)
    }

    fn value_type(&self, ids: &[Id], args: &[Ty]) -> Option<Ty> {
        let id = *ids.first()?;
        let def = self.def(id);
        if !matches!(text(&def["k"]), "var" | "field" | "item") {
            return None;
        }
        let ty = self.ty((id.0, number(&def["t"])));
        Some(self.bind_scope(ty, (id.0, number(&def["s"])), args))
    }

    /// Replace template parameters of a class by its arguments.
    fn bind(&self, ty: Ty, class: Id, args: &[Ty]) -> Ty {
        self.bind_scope(ty, (class.0, number(&self.def(class)["o"])), args)
    }

    fn bind_scope(&self, ty: Ty, scope: Id, args: &[Ty]) -> Ty {
        if args.is_empty() {
            return ty;
        }
        self.replace(ty, scope, args)
    }

    fn replace(&self, ty: Ty, scope: Id, args: &[Ty]) -> Ty {
        let all = |list: Vec<Ty>| -> Vec<Ty> {
            list.into_iter()
                .map(|t| self.replace(t, scope, args))
                .collect()
        };
        match ty {
            Ty::Param(own, name) if own == scope => rows(&self.scope(scope)["gen"])
                .position(|g| *g == name.as_str())
                .and_then(|n| args.get(n).cloned())
                .unwrap_or(Ty::Unknown),
            Ty::Class(id, list) => Ty::Class(id, all(list)),
            Ty::Ext(name, list) => Ty::Ext(name, all(list)),
            Ty::Ptr(inner) => Ty::Ptr(Box::new(self.replace(*inner, scope, args))),
            Ty::Const(inner) => constant(self.replace(*inner, scope, args)),
            Ty::Fn(inner) => Ty::Fn(Box::new(self.replace(*inner, scope, args))),
            other => other,
        }
    }

    /// The object of a member access. Smart pointers forward `->`.
    fn object(&self, mut ty: Ty, arrow: bool) -> Option<Ty> {
        if !arrow {
            return match ty {
                Ty::Ptr(_) | Ty::Unknown => None,
                other => Some(other),
            };
        }
        for _ in 0..4 {
            match ty {
                Ty::Ptr(inner) => return Some(*inner),
                Ty::Const(inner) if matches!(*inner, Ty::Ptr(_)) => ty = *inner,
                other => {
                    ty = match bare(other.clone()) {
                        Ty::Ext(name, args) => Ty::Ptr(Box::new(known::pointee(&name, &args)?)),
                        _ => self.operator(&other, "operator->")?,
                    }
                }
            }
        }
        None
    }

    fn pointee(&self, ty: Ty) -> Option<Ty> {
        match ty {
            Ty::Ptr(inner) => Some(*inner),
            Ty::Const(inner) if matches!(*inner, Ty::Ptr(_)) => self.pointee(*inner),
            other => self
                .operator(&other, "operator*")
                .or_else(|| match bare(other) {
                    Ty::Ext(name, args) => known::pointee(&name, &args),
                    _ => None,
                }),
        }
    }

    /// Result of a member function without arguments, or of a binary operator.
    fn operator(&self, object: &Ty, name: &str) -> Option<Ty> {
        let Ty::Class(class, args) = bare(object.clone()) else {
            return None;
        };
        let Res::Values(ids, args, _) = self.in_class(class, &args, name, Want::Value, 0)? else {
            return None;
        };
        let fixed = matches!(object, Ty::Const(_));
        let id = ids
            .iter()
            .copied()
            .find(|&id| (self.def(id)["c"] == true) == fixed)
            .or_else(|| ids.first().copied())?;
        self.returned(id, &args, &[])
    }

    /// Result of `object[index]`.
    fn indexed(&self, object: &Ty, (file, index): (usize, &Value)) -> Option<Ty> {
        let Ty::Class(class, args) = bare(object.clone()) else {
            return None;
        };
        let at: Vec<Id> = rows(index).map(|r| (file, number(r))).collect();
        let values: Vec<_> = at.iter().map(|&id| self.ty(id)).collect();
        let Res::Values(ids, args, _) =
            self.in_class(class, &args, "operator[]", Want::Value, 0)?
        else {
            return None;
        };
        let fixed = matches!(object, Ty::Const(_));
        let (id, _) = self.choose(&ids, &args, Some(&values), Some(fixed), &at, 0)?;
        self.returned(id, &args, &values)
    }

    /// Operators outside of classes that a use in `space` can mean.
    fn free(&self, from: usize, space: &str, name: &str, values: &[Ty]) -> Vec<Id> {
        let mut found = Vec::new();
        let mut take = |res: Option<Res>| {
            if let Some(Res::Values(ids, _, None)) = res {
                for id in ids {
                    if !found.contains(&id) {
                        found.push(id);
                    }
                }
            }
        };
        for value in values {
            take(self.associated(from, name, std::slice::from_ref(value)));
        }
        take(self.outwards(from, space, name, Want::Value));
        found
    }

    /// The overloads that can take the values. `given` counts explicit template arguments.
    fn viable(
        &self,
        ids: &[Id],
        args: &[Ty],
        values: &[Ty],
        fixed: Option<bool>,
        given: usize,
    ) -> Vec<Id> {
        let fits = |&id: &Id| {
            let def = self.def(id);
            let most = def["a"][1].as_u64().map_or(usize::MAX, |n| n as usize);
            let fits = |(n, value): (usize, &Ty)| {
                !matches!(self.cost(value, &self.parameter(id, n, args)), Fit::Never)
            };
            number(&def["a"][0]) <= values.len()
                && values.len() <= most
                && self.templated(id, given)
                && (fixed != Some(true) || def["c"] == true)
                && values.iter().enumerate().all(fits)
        };
        ids.iter().copied().filter(fits).collect()
    }

    /// Whether a function can have that many explicit template arguments.
    fn templated(&self, id: Id, given: usize) -> bool {
        match self.def(id)["g"].as_u64() {
            Some(needed) => needed as usize <= given,
            None => given == 0,
        }
    }

    /// Result of a call whose overload is not clear, if it is the same for all.
    fn agreed(&self, ids: &[Id], args: &[Ty], values: &[Ty], explicit: &[Ty]) -> Option<Ty> {
        let ty = self.explicit(*ids.first()?, args, values, explicit)?;
        (ty != Ty::Unknown
            && ids[1..]
                .iter()
                .all(|&id| self.explicit(id, args, values, explicit).as_ref() == Some(&ty)))
        .then_some(ty)
    }

    /// Type of an operator between values of classes and enums.
    fn applied(&self, scope: Id, name: &str, at: &[Id]) -> Option<Ty> {
        let values: Vec<_> = at.iter().map(|&id| self.ty(id)).collect();
        let found = self.operands(scope, name, &values)?;
        match self.picked(&found, &values, at) {
            Some((first, _, true)) => self.returned(first, &found.args, &values[1..]),
            Some((first, _, false)) => self.returned(first, &[], &values),
            None if found.outside.is_empty() => {
                self.agreed(&found.inside, &found.args, &values[1..], &[])
            }
            None if found.inside.is_empty() => self.agreed(&found.outside, &[], &values, &[]),
            None => {
                let ty = self.agreed(&found.inside, &found.args, &values[1..], &[])?;
                (self.agreed(&found.outside, &[], &values, &[]).as_ref() == Some(&ty)).then_some(ty)
            }
        }
    }

    /// The functions that an operator can mean.
    fn operands(&self, (file, mut scope): Id, name: &str, values: &[Ty]) -> Option<Operands> {
        let left = bare(values.first()?.clone());
        let kinds = |test: fn(&Ty) -> bool| values.iter().any(|v| test(&bare(v.clone())));
        let classes = kinds(|ty| matches!(ty, Ty::Class(..)));
        if left == Ty::Unknown || !classes && !kinds(|ty| matches!(ty, Ty::Enum(_))) {
            return None;
        }
        let mut found = Operands {
            fixed: Some(matches!(values[0], Ty::Const(_))),
            class: None,
            own: Vec::new(),
            args: Vec::new(),
            inside: Vec::new(),
            outside: Vec::new(),
        };
        if let Ty::Class(id, args) = &left {
            found.class = Some(*id);
            let members = if name == "operator=" {
                // A derived class hides the ones of its bases.
                let own = (id.0, number(&self.def(*id)["o"]));
                let list = self.inner(own).and_then(|names| names.get(name));
                list.map(|list| (list.clone(), args.clone()))
            } else {
                match self.in_class(*id, args, name, Want::Value, 0) {
                    Some(Res::Values(ids, args, _)) => Some((ids, args)),
                    _ => None,
                }
            };
            (found.own, found.args) = members.unwrap_or_default();
            found.inside = self.viable(&found.own, &found.args, &values[1..], found.fixed, 0);
        }
        if member_only(name) {
            return Some(found);
        }
        let space = loop {
            match &self.files[file].known.spaces[scope] {
                Some((space, _)) => break space,
                None => scope = number(&self.scope((file, scope))["p"]),
            }
        };
        let ids = self.free(file, space, name, values);
        found.outside = self.viable(&ids, &[], values, None, 0);
        if !classes {
            // The built-in operator is better than one that needs a conversion.
            found.outside.retain(|&id| {
                values.iter().enumerate().any(|(n, value)| {
                    let own = bare(self.parameter(id, n, &[]));
                    let value = bare(value.clone());
                    matches!(value, Ty::Enum(_)) && (own == value || matches!(own, Ty::Param(..)))
                })
            });
        }
        Some(found)
    }

    /// The function that an operator selects, its definition, and whether it is a member.
    fn picked(&self, found: &Operands, values: &[Ty], at: &[Id]) -> Option<(Id, Option<Id>, bool)> {
        let member = || {
            self.choose(
                &found.inside,
                &found.args,
                Some(&values[1..]),
                found.fixed,
                &at[1..],
                0,
            )
            .map(|(first, id)| (first, id, true))
        };
        let free = || {
            let (first, id) = self.choose(&found.outside, &[], Some(values), None, at, 0)?;
            // A library type can have its own operator for a value of unknown type.
            let known = |n: usize| {
                let own = self.parameter(first, n, &[]);
                matches!(self.cost(&values[n], &own), Fit::Cost(_))
            };
            (known(0) && (found.class.is_some() || values.len() < 2 || known(1)))
                .then_some((first, id, false))
        };
        match (found.inside.is_empty(), found.outside.is_empty()) {
            (false, true) => member(),
            (true, false) => free(),
            (false, false) => {
                // The better one for the right side, as the left one fits a member exactly.
                let (inner, outer) = (member()?, free()?);
                let cost = |own: Ty| match self.cost(values.get(1)?, &own) {
                    Fit::Cost(cost) => Some(cost),
                    _ => None,
                };
                let inside = cost(self.parameter(inner.0, 0, &found.args))?;
                let outside = cost(self.parameter(outer.0, 1, &[]))?;
                let template = |id: Id| self.def(id)["g"].is_u64();
                let left = match self.cost(&values[0], &self.parameter(outer.0, 0, &[])) {
                    Fit::Cost(cost) => cost,
                    _ => return None,
                };
                match (inside.cmp(&outside), template(inner.0), template(outer.0)) {
                    (std::cmp::Ordering::Less, ..) => Some(inner),
                    (std::cmp::Ordering::Greater, ..) if left == 0 => Some(outer),
                    (std::cmp::Ordering::Equal, ..) if left > 0 => Some(inner),
                    (std::cmp::Ordering::Equal, false, true) => Some(inner),
                    (std::cmp::Ordering::Equal, true, false) => Some(outer),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The function that an operator of a class or enum calls. The first element is None
    /// if it is an implicit assignment, and the second one the class of the left side.
    fn operated(&self, file: usize, entry: &Value) -> Option<(Option<Id>, Option<Id>)> {
        let name = text(&entry[2]);
        let at: Vec<Id> = std::iter::once(&entry[3])
            .chain(rows(&entry[4]))
            .map(|r| (file, number(r)))
            .collect();
        let values: Vec<_> = at.iter().map(|&id| self.ty(id)).collect();
        let found = self.operands((file, number(&entry[1])), name, &values)?;
        if name == "operator=" && found.class.is_some() {
            let class = found.class;
            let own = |ty: Ty| matches!(bare(ty), Ty::Class(id, _) if Some(id) == class);
            // The implicit one takes the class itself.
            let copies = |&id: &Id| own(self.parameter(id, 0, &[]));
            if own(values.get(1)?.clone()) && !found.own.iter().any(copies) {
                return Some((None, class));
            }
        }
        let id = self.picked(&found, &values, &at)?.1?;
        Some((Some(id), found.class))
    }

    fn returned(&self, id: Id, args: &[Ty], values: &[Ty]) -> Option<Ty> {
        let def = self.def(id);
        if !matches!(text(&def["k"]), "fn" | "proto") {
            return None;
        }
        let mut ty = self.ty((id.0, number(&def["t"])));
        if let Some(Res::Class(class)) = self.class_of(id) {
            ty = self.bind(ty, class, args);
        }
        // Parameters of a function template follow from the arguments.
        if let Some(own) = def["o"].as_u64() {
            let scope = (id.0, own as usize);
            if self.scope(scope)["gen"].is_array() {
                let mut bound: Vec<_> = rows(&self.scope(scope)["gen"])
                    .map(|_| Ty::Unknown)
                    .collect();
                for (own, value) in rows(&def["ps"]).zip(values) {
                    self.unify(&self.ty((id.0, number(own))), value, scope, &mut bound);
                }
                ty = self.replace(ty, scope, &bound);
            }
        }
        Some(ty)
    }

    fn unify(&self, own: &Ty, value: &Ty, scope: Id, bound: &mut [Ty]) {
        match (own, value) {
            (Ty::Param(at, name), value) if *at == scope => {
                let place = rows(&self.scope(scope)["gen"]).position(|g| *g == name.as_str());
                if let Some(slot) = place.and_then(|n| bound.get_mut(n)) {
                    if *slot == Ty::Unknown {
                        *slot = value.clone();
                    }
                }
            }
            (Ty::Const(own), Ty::Const(value)) => self.unify(own, value, scope, bound),
            (Ty::Const(own), value) => self.unify(own, value, scope, bound),
            (Ty::Ptr(own), Ty::Ptr(value)) => self.unify(own, value, scope, bound),
            (own, Ty::Const(value)) => self.unify(own, value, scope, bound),
            (Ty::Class(a, own), Ty::Class(b, value)) if a == b => {
                own.iter()
                    .zip(value)
                    .for_each(|(o, v)| self.unify(o, v, scope, bound));
            }
            (Ty::Ext(a, own), Ty::Ext(b, value)) if a == b => {
                own.iter()
                    .zip(value)
                    .for_each(|(o, v)| self.unify(o, v, scope, bound));
            }
            _ => {}
        }
    }

    /// Class of a member, also of one defined outside of it.
    fn class_of(&self, id: Id) -> Option<Res> {
        let def = self.def(id);
        if def["o"].is_u64() && self.scope((id.0, number(&def["o"])))["q"].is_string() {
            return self.owner(id);
        }
        let scope = self.scope((id.0, number(&def["s"])));
        (scope["k"] == "class").then(|| Res::Class((id.0, number(&scope["d"]))))
    }

    // Calls

    /// Type of a call expression.
    fn result(&self, id: Id) -> Option<Ty> {
        let facts = self.files[id.0].facts;
        let entry = &facts["exprs"][id.1];
        let callee = &facts["exprs"][number(&entry[1])];
        let at: Vec<Id> = rows(&entry[2]).map(|r| (id.0, number(r))).collect();
        let values: Vec<_> = at.iter().map(|&id| self.ty(id)).collect();
        match text(&callee[0]) {
            "V" => match bare(self.ty((id.0, number(&callee[1])))) {
                Ty::Fn(ty) => Some(*ty),
                Ty::Ptr(inner) => match *inner {
                    Ty::Fn(ty) => Some(*ty),
                    _ => None,
                },
                other => self.operator(&other, "operator()"),
            },
            "I" => {
                let scope = (id.0, number(&callee[1]));
                let explicit: Vec<_> = rows(&callee[3])
                    .map(|r| self.ty((id.0, number(r))))
                    .collect();
                match self.path(scope, text(&callee[2]), Want::Value) {
                    Some(Res::Values(ids, args, _)) => {
                        if let Some(Ty::Fn(ty)) = self.value_type(&ids, &args) {
                            return Some(*ty);
                        }
                        let (fixed, given) = (self.fixed(scope), explicit.len());
                        match self.choose(&ids, &args, Some(&values), fixed, &at, given) {
                            Some((chosen, _)) => self.explicit(chosen, &args, &values, &explicit),
                            None => {
                                let all = self.viable(&ids, &args, &values, None, given);
                                self.agreed(&all, &args, &values, &explicit)
                            }
                        }
                    }
                    Some(Res::Class(class)) => Some(Ty::Class(class, explicit)),
                    Some(Res::Alias(list)) => Some(self.aliased(&list)),
                    Some(Res::Param(scope, name)) => Some(Ty::Param(scope, name)),
                    None => known::function(text(&callee[2]), &explicit, &values),
                    _ => None,
                }
            }
            "M" => {
                let object = self.object(self.ty((id.0, number(&callee[1]))), callee[3] == true)?;
                let name = text(&callee[2]);
                let fixed = matches!(object, Ty::Const(_));
                match bare(object) {
                    Ty::Class(class, args) => {
                        let explicit: Vec<_> = rows(&callee[4])
                            .map(|r| self.ty((id.0, number(r))))
                            .collect();
                        match self.in_class(class, &args, name, Want::Value, 0)? {
                            Res::Values(ids, args, _) => {
                                if let Some(Ty::Fn(ty)) = self.value_type(&ids, &args) {
                                    return Some(*ty);
                                }
                                let (fixed, given) = (Some(fixed), explicit.len());
                                match self.choose(&ids, &args, Some(&values), fixed, &at, given) {
                                    Some((chosen, _)) => {
                                        self.explicit(chosen, &args, &values, &explicit)
                                    }
                                    None => {
                                        let all = self.viable(&ids, &args, &values, fixed, given);
                                        self.agreed(&all, &args, &values, &explicit)
                                    }
                                }
                            }
                            _ => None,
                        }
                    }
                    Ty::Ext(own, args) => {
                        let ty = known::method(&own, &args, name)?;
                        Some(if fixed && matches!(name, "front" | "back" | "at") {
                            constant(ty)
                        } else {
                            ty
                        })
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn explicit(&self, id: Id, args: &[Ty], values: &[Ty], explicit: &[Ty]) -> Option<Ty> {
        let def = self.def(id);
        if explicit.is_empty() || !def["o"].is_u64() {
            return self.returned(id, args, values);
        }
        let ty = self.ty((id.0, number(&def["t"])));
        Some(self.replace(ty, (id.0, number(&def["o"])), explicit))
    }

    /// Definition of a declared function, if the project has exactly one.
    fn definition(&self, id: Id) -> Option<Id> {
        let def = self.def(id);
        if def["k"] != "proto" {
            return (def["k"] == "fn").then_some(id);
        }
        self.remember(&self.state.definitions, id, None, || {
            self.defined(id).flatten()
        })
    }

    /// As `definition` for a prototype. The outer `None` is for one in no namespace.
    fn defined(&self, id: Id) -> Option<Option<Id>> {
        let def = self.def(id);
        let name = text(&def["n"]);
        let mut found: Vec<Id> = match self.class_of(id) {
            Some(Res::Class(class)) => {
                let outside = self.outside(name);
                outside.classes.get(&class).cloned().unwrap_or_default()
            }
            _ => {
                let (space, _) = self.files[id.0].known.spaces[number(&def["s"])].clone()?;
                let same = self.global.get(&within(&space, name));
                let same = same.into_iter().flatten().copied();
                let seen =
                    |d: &Id| !self.internal(*d) || d.0 == id.0 || self.includes.reaches(d.0, id.0);
                let same = same.filter(|&d| self.def(d)["k"] == "fn").filter(seen);
                let mut found: Vec<Id> = same.collect();
                found.extend(self.outside(name).spaces.get(&space).into_iter().flatten());
                found
            }
        };
        // A definition of another overload differs in its types.
        let other = |d: Id| {
            let (shape, scope) = (&self.def(d)["sg"], (id.0, number(&def["s"])));
            let inside = self.inner(scope).and_then(|names| names.get(name));
            let space = self.files[id.0].known.spaces[scope.1].as_ref();
            let list = inside.or_else(|| self.global.get(&within(&space?.0, name)));
            list.into_iter()
                .flatten()
                .any(|&o| self.def(o)["k"] == "proto" && self.def(o)["sg"] == *shape)
        };
        let own = &self.def(id)["sg"];
        let exact = |d: &Id| {
            self.def(*d)["sg"] == *own && (self.def(*d)["c"] == true) == (def["c"] == true)
        };
        if found.iter().any(exact) {
            found.retain(exact);
        } else {
            let cpp = self.files[id.0].facts["cpp"] == true;
            found.retain(|&d| {
                !(cpp && other(d)) && rows(&self.def(d)["sg"]).count() == rows(own).count()
                    || !cpp && def["a"][1].is_null()
            });
        }
        if found.len() > 1 {
            // Programs of one repository can define the same name. Follow the header.
            let near: Vec<_> = found
                .iter()
                .copied()
                .filter(|d| self.includes.reaches(d.0, id.0))
                .collect();
            if !near.is_empty() {
                found = near;
            }
        }
        Some(unique(found.into_iter()))
    }

    /// Whether only its own translation unit sees a function.
    fn internal(&self, id: Id) -> bool {
        let def = self.def(id);
        def["st"] == true
            || self.files[id.0].known.spaces[number(&def["s"])]
                .as_ref()
                .is_some_and(|(_, hidden)| *hidden)
    }

    /// The overload that a call selects: its first declaration, and its definition
    /// if there is one. `at` are the expressions of the values, if they are known.
    fn choose(
        &self,
        ids: &[Id],
        args: &[Ty],
        values: Option<&[Ty]>,
        fixed: Option<bool>,
        at: &[Id],
        given: usize,
    ) -> Option<(Id, Option<Id>)> {
        let first = self.def(*ids.first()?);
        // C has no overloads.
        let single = ids.iter().any(|id| self.files[id.0].facts["cpp"] != true)
            || ids
                .iter()
                .all(|&id| self.def(id)["sg"] == first["sg"] && self.def(id)["c"] == first["c"]);
        let mut fits: Vec<(Vec<u8>, Id)> = Vec::new();
        // Kinds of references decide between overloads that are equal otherwise.
        let mut ties: HashMap<Id, Vec<u8>> = HashMap::new();
        let mut open = HashSet::new();
        for &id in ids {
            let def = self.def(id);
            if !matches!(text(&def["k"]), "fn" | "proto") {
                return None;
            }
            let Some(values) = values else {
                fits.push((vec![], id));
                continue;
            };
            let most = def["a"][1].as_u64().map_or(usize::MAX, |n| n as usize);
            if values.len() < number(&def["a"][0])
                || values.len() > most
                || !self.templated(id, given)
            {
                continue;
            }
            if single {
                fits.push((vec![], id));
                continue;
            }
            let own = def["c"] == true;
            let mut costs = vec![match fixed {
                Some(true) if !own && def["st"] != true && self.class_of(id).is_some() => continue,
                Some(false) if own => 1,
                _ => 0,
            }];
            let mut possible = true;
            let mut unclear = Vec::new();
            let mut bound: HashMap<String, Ty> = HashMap::new();
            for (n, value) in values.iter().enumerate() {
                if def["ps"].get(n).is_none() {
                    costs.push(9);
                    continue;
                }
                let own = self.parameter(id, n, args);
                if let Ty::Param(_, name) = bare(own.clone()) {
                    // All arguments must give one type to a template parameter.
                    let value = match bare(value.clone()) {
                        Ty::Prim(p) if p == "zero" => Ty::Prim("int".into()),
                        value => value,
                    };
                    if value != Ty::Unknown
                        && *bound.entry(name).or_insert_with(|| value.clone()) != value
                    {
                        possible = false;
                    }
                }
                match self.cost(value, &own) {
                    Fit::Cost(cost) => match self.held(at.get(n), value, &own, &def["sg"][n]) {
                        Some(tie) => {
                            costs.push(cost);
                            ties.entry(id).or_default().push(tie);
                        }
                        None => possible = false,
                    },
                    Fit::Open => {
                        unclear.push(n);
                        costs.push(0);
                    }
                    Fit::Never => possible = false,
                }
            }
            if possible {
                fits.push((costs, id));
                open.extend(unclear);
            }
        }
        if fits.len() > 1 && !single {
            // One overload must be at least as good for every argument.
            let better = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a <= b);
            let mut best: Vec<_> = fits
                .iter()
                .filter(|(costs, _)| fits.iter().all(|(other, _)| better(costs, other)))
                .cloned()
                .collect();
            // Functions win over templates.
            let template = |id: Id| {
                let def = self.def(id);
                def["o"].is_u64() && self.scope((id.0, number(&def["o"])))["gen"].is_array()
            };
            if best.iter().any(|(_, id)| !template(*id)) {
                best.retain(|(_, id)| !template(*id));
            }
            let tie = |id: &Id| ties.get(id).map_or(&[][..], Vec::as_slice);
            if best.iter().any(|(_, id)| tie(id) != tie(&best[0].1)) {
                let all = best.clone();
                best.retain(|(_, id)| all.iter().all(|(_, other)| better(tie(id), tie(other))));
            }
            let chosen = best.first()?.1;
            // An argument of unknown type must not make a difference.
            if open.iter().any(|&n| {
                let own = self.parameter(chosen, n, args);
                fits.iter()
                    .any(|(_, other)| self.parameter(*other, n, args) != own)
            }) {
                return None;
            }
            fits = best;
        }
        // Declarations and the definition of one function.
        let mut kinds: Vec<Option<Id>> = Vec::new();
        for (_, id) in &fits {
            let own = self.definition(*id);
            if !kinds.contains(&own) {
                kinds.push(own);
            }
        }
        let same = |a: Id, b: Id| {
            self.def(a)["sg"] == self.def(b)["sg"] && self.def(a)["c"] == self.def(b)["c"]
        };
        let first = fits.first()?.1;
        match kinds[..] {
            [Some(id)] => Some((first, Some(id))),
            [None] => fits
                .iter()
                .all(|(_, id)| same(*id, first))
                .then_some((first, None)),
            // A repeated declaration.
            [Some(id), None] | [None, Some(id)] if self.def(id)["if"] != true => fits
                .iter()
                .all(|(_, other)| same(*other, first))
                .then_some((first, Some(id))),
            _ => None,
        }
    }

    /// How a value binds to a reference, less is better. None if it cannot.
    fn held(&self, at: Option<&Id>, value: &Ty, own: &Ty, shape: &Value) -> Option<u8> {
        let shape = text(shape);
        let moves = shape.ends_with("& & ") || shape.ends_with("&& ");
        let (kind, param) = (bare(value.clone()), bare(own.clone()));
        if !shape.ends_with("& ") || !matches!(param, Ty::Class(..) | Ty::Ext(..)) {
            return Some(0);
        }
        // A conversion makes a new value.
        let same = match (&kind, &param) {
            (Ty::Class(a, _), Ty::Class(b, _)) => a == b || self.derives(*a, *b, 0),
            (Ty::Ext(a, _), Ty::Ext(b, _)) => a == b,
            _ => false,
        };
        let new = match at {
            _ if !same => true,
            Some(&at) => match self.renewed(at) {
                Some(new) => new,
                None => return Some(0),
            },
            None => return Some(0),
        };
        let constant = matches!(value, Ty::Const(_));
        if moves {
            return (new && !(same && constant)).then_some(0);
        }
        if shape.starts_with("const ") {
            return Some(u8::from(new || !constant));
        }
        // A library type can derive from the one of the parameter.
        let library = matches!((&kind, &param), (Ty::Ext(..), Ty::Ext(..)));
        (!new || library).then_some(if constant { 3 } else { 0 })
    }

    /// Whether an expression makes a new value, not one that has a place.
    fn renewed(&self, id: Id) -> Option<bool> {
        let entry = &self.files[id.0].facts["exprs"][id.1];
        match text(&entry[0]) {
            "T" | "C" | "P" | "auto" | "E" | "O" | "D" | "I" | "M" | "*" | "[]" => Some(false),
            "R" | "X" | "u" => Some(true),
            "b" if !matches!(text(&entry[1]), "<<" | ">>") => Some(true),
            "K" => {
                let callee = &self.files[id.0].facts["exprs"][number(&entry[1])];
                let path = text(&callee[2]);
                if matches!(path, "std::move" | "move") {
                    return Some(true);
                }
                let id = self.called(id)?;
                Some(self.def(id)["ref"].as_bool().unwrap_or(true))
            }
            _ => None,
        }
    }

    /// Function or class that a call names.
    fn called(&self, id: Id) -> Option<Id> {
        let facts = self.files[id.0].facts;
        let entry = &facts["exprs"][id.1];
        let callee = &facts["exprs"][number(&entry[1])];
        let values: Vec<_> = rows(&entry[2])
            .map(|r| self.ty((id.0, number(r))))
            .collect();
        let (found, fixed) = match text(&callee[0]) {
            "I" => {
                let scope = (id.0, number(&callee[1]));
                let found = self.path(scope, text(&callee[2]), Want::Value)?;
                (found, self.fixed(scope))
            }
            "M" => {
                let object = self.object(self.ty((id.0, number(&callee[1]))), callee[3] == true)?;
                let fixed = matches!(object, Ty::Const(_));
                let Ty::Class(class, args) = bare(object) else {
                    return None;
                };
                let found = self.in_class(class, &args, text(&callee[2]), Want::Value, 0)?;
                (found, Some(fixed))
            }
            _ => return None,
        };
        match found {
            Res::Class(id) => Some(id),
            Res::Alias(list) => match self.aliased(&list) {
                Ty::Class(id, _) => Some(id),
                _ => None,
            },
            Res::Values(ids, args, _) => {
                let given = rows(&callee[if callee[0] == "M" { 4 } else { 3 }]).count();
                Some(
                    self.choose(&ids, &args, Some(&values), fixed, &[], given)?
                        .0,
                )
            }
            _ => None,
        }
    }

    fn parameter(&self, id: Id, n: usize, args: &[Ty]) -> Ty {
        let ty = self.def(id)["ps"]
            .get(n)
            .map_or(Ty::Unknown, |row| self.ty((id.0, number(row))));
        match self.class_of(id) {
            Some(Res::Class(class)) => self.bind(ty, class, args),
            _ => ty,
        }
    }

    /// How far a value is from a parameter.
    fn cost(&self, value: &Ty, own: &Ty) -> Fit {
        let (value, own) = (bare(value.clone()), bare(own.clone()));
        Fit::Cost(match (&value, &own) {
            (_, Ty::Param(..)) => 0,
            (Ty::Unknown | Ty::Param(..), _) | (_, Ty::Unknown) => return Fit::Open,
            _ if value == own => 0,
            (Ty::Prim(a), Ty::Prim(b)) => match (a.as_str(), b.as_str()) {
                ("zero", "int") => 0,
                (
                    "bool" | "char" | "signed char" | "unsigned char" | "short" | "unsigned short",
                    "int",
                )
                | ("float", "double") => 2,
                _ => 5,
            },
            (Ty::Prim(a), Ty::Ptr(_) | Ty::Fn(_)) => match a.as_str() {
                "null" => 0,
                "zero" => 5,
                _ => return Fit::Never,
            },
            (Ty::Ptr(_), Ty::Prim(b)) if b == "bool" => 6,
            (Ty::Ptr(_), Ty::Prim(_)) => return Fit::Never,
            (Ty::Ptr(a), Ty::Ptr(b)) => {
                let added = match (&**a, &**b) {
                    (Ty::Const(_), Ty::Const(_)) => 0,
                    (Ty::Const(_), Ty::Unknown | Ty::Param(..) | Ty::Fn(_)) => 0,
                    (Ty::Const(_), _) => return Fit::Never,
                    (_, Ty::Const(_)) => 1,
                    _ => 0,
                };
                match (bare((**a).clone()), bare((**b).clone())) {
                    (_, Ty::Param(..)) => added,
                    (Ty::Unknown | Ty::Param(..), _) | (_, Ty::Unknown) => return Fit::Open,
                    (a, b) if a == b => added,
                    (_, Ty::Prim(p)) if p == "void" => 5,
                    (Ty::Class(a, _), Ty::Class(b, _)) if a == b => added,
                    (Ty::Class(a, _), Ty::Class(b, _)) if self.derives(a, b, 0) => 4,
                    (Ty::Fn(_), Ty::Fn(_)) => return Fit::Open,
                    // A name from a library can be an alias of a primitive type.
                    (Ty::Ext(name, _), Ty::Prim(_)) | (Ty::Prim(_), Ty::Ext(name, _))
                        if !known::class(&name) =>
                    {
                        return Fit::Open
                    }
                    (Ty::Ext(a, _), Ty::Ext(b, _)) if !known::class(&a) || !known::class(&b) => {
                        return Fit::Open
                    }
                    _ => return Fit::Never,
                }
            }
            (Ty::Class(a, _), Ty::Class(b, _)) if a == b => 0,
            (Ty::Class(a, _), Ty::Class(b, _)) if self.derives(*a, *b, 0) => 4,
            (Ty::Enum(_), Ty::Prim(b)) => {
                if b == "int" {
                    2
                } else {
                    5
                }
            }
            // A template finds its arguments without any conversion.
            (Ty::Prim(_) | Ty::Ptr(_) | Ty::Enum(_), Ty::Class(_, list)) if self.deduces(list) => {
                return Fit::Never
            }
            (Ty::Prim(_) | Ty::Ptr(_) | Ty::Enum(_), Ty::Ext(name, list))
                if known::class(name) && self.deduces(list) =>
            {
                return Fit::Never
            }
            (Ty::Ext(a, _), Ty::Ext(b, list))
                if a != b && known::class(a) && known::class(b) && self.deduces(list) =>
            {
                return Fit::Never
            }
            (Ty::Class(id, _), Ty::Ext(name, list))
                if known::class(name) && self.def(*id)["b"].is_null() && self.deduces(list) =>
            {
                return Fit::Never
            }
            (Ty::Ext(a, own), Ty::Ext(b, other)) if a == b && own.len() == other.len() => {
                let differ = |(a, b): (&Ty, &Ty)| {
                    let kind = |ty: &Ty| matches!(ty, Ty::Prim(_) | Ty::Class(..) | Ty::Enum(_));
                    kind(a) && kind(b) && a != b && !self.deduces(std::slice::from_ref(b))
                };
                if own.iter().zip(other).any(differ) {
                    return Fit::Never;
                }
                0
            }
            (_, Ty::Class(class, _)) => return self.converts(&value, *class),
            (Ty::Class(..), _) if self.casts(&value) => return Fit::Open,
            (Ty::Class(..) | Ty::Prim(_) | Ty::Ptr(_) | Ty::Enum(_), Ty::Enum(_))
            | (Ty::Class(..), Ty::Prim(_) | Ty::Ptr(_))
            | (Ty::Enum(_), Ty::Ptr(_)) => return Fit::Never,
            (Ty::Class(class, _), Ty::Ext(name, _))
                if known::class(name) && self.def(*class)["b"].is_null() =>
            {
                return Fit::Never
            }
            (Ty::Ext(name, _), Ty::Prim(_) | Ty::Ptr(_) | Ty::Enum(_)) if known::class(name) => {
                return Fit::Never
            }
            (Ty::Ext(a, own), Ty::Ext(b, other))
                if a == b && (own.is_empty() || other.is_empty()) =>
            {
                0
            }
            (Ty::Prim(a), Ty::Ext(name, _)) if known::string(name) => {
                if a == "null" {
                    8
                } else {
                    return Fit::Never;
                }
            }
            (Ty::Enum(_), Ty::Ext(name, _)) if known::string(name) => return Fit::Never,
            (Ty::Ptr(_) | Ty::Ext(..), Ty::Ext(name, _)) if known::class(name) => 8,
            // Conversions that an unknown name can define.
            _ => return Fit::Open,
        })
    }

    /// Whether types have parameters that the call of a function template gives.
    fn deduces(&self, types: &[Ty]) -> bool {
        types.iter().any(|ty| match ty {
            Ty::Param(scope, _) => self.scope(*scope)["k"] != "class",
            Ty::Class(_, list) | Ty::Ext(_, list) => self.deduces(list),
            Ty::Ptr(inner) | Ty::Const(inner) | Ty::Fn(inner) => {
                self.deduces(std::slice::from_ref(inner))
            }
            _ => false,
        })
    }

    /// Whether a class has conversion operators.
    fn casts(&self, value: &Ty) -> bool {
        let Ty::Class(class, args) = value else {
            return false;
        };
        self.in_class(*class, args, "operator", Want::Value, 0)
            .is_some()
    }

    /// Conversion through a constructor of a class.
    fn converts(&self, value: &Ty, class: Id) -> Fit {
        if self.casts(value) {
            return Fit::Open;
        }
        if self.too_deep() {
            return Fit::Open;
        }
        let name = text(&self.def(class)["n"])
            .rsplit("::")
            .next()
            .unwrap_or_default();
        let scope = (class.0, number(&self.def(class)["o"]));
        self.state.nesting.set(self.state.nesting.get() + 16);
        let list = self
            .inner(scope)
            .and_then(|names| names.get(name))
            .into_iter()
            .flatten();
        let mut found = Fit::Never;
        for &id in list {
            let def = self.def(id);
            if def["ex"] == true || number(&def["a"][0]) > 1 || def["a"][1] == 0 {
                continue;
            }
            let own = self.parameter(id, 0, &[]);
            if matches!(bare(own.clone()), Ty::Class(own, _) if own == class) {
                continue;
            }
            match self.cost(value, &own) {
                Fit::Cost(cost) if cost < 8 => found = Fit::Cost(8),
                Fit::Open if matches!(found, Fit::Never) => found = Fit::Open,
                _ => {}
            }
        }
        self.state.nesting.set(self.state.nesting.get() - 16);
        found
    }

    fn derives(&self, class: Id, base: Id, depth: usize) -> bool {
        depth < MAX_DEPTH
            && rows(&self.def(class)["b"]).any(|row| match self.ty((class.0, number(row))) {
                Ty::Class(own, _) => own == base || self.derives(own, base, depth + 1),
                _ => false,
            })
    }

    // Sites

    fn node(&self, id: Id) -> Option<&'a Value> {
        let def = self.def(id);
        let kinds: &[&str] = match text(&def["k"]) {
            "fn" => &["function", "method"],
            "class" => &["class", "struct", "type_alias"],
            "enum" => &["enum"],
            "alias" => &["type_alias", "struct", "enum", "class"],
            "var" => &["variable", "constant"],
            _ => return None,
        };
        let place = (def["l"][0].as_u64()?, def["l"][1].as_u64()?);
        let list = self.files[id.0].nodes().get(&place)?;
        list.iter()
            .copied()
            .find(|n| n["kind"].as_str().is_some_and(|k| kinds.contains(&k)))
    }

    /// Whether a directive that the file sees replaces a name. One that renames
    /// to a name without a declaration also renames the definition.
    fn replaced(&self, from: usize, name: &str) -> bool {
        self.macros.get(name).is_some_and(|files| {
            let reach = self.reach(from);
            files.iter().any(|(file, rename)| {
                reach.contains(*file)
                    && rename.is_none_or(|to| !to.contains(name) || self.declared.contains(to))
            })
        })
    }

    fn denoted(&self, res: Res) -> Option<&'a Value> {
        match res {
            Res::Class(id) | Res::Enum(id) => self.node(id),
            Res::Alias(list) => match list[..] {
                [id] if self.def(id)["if"] != true || !known::libc(text(&self.def(id)["n"])) => {
                    self.node(id)
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn function(
        &self,
        res: Res,
        values: Option<&[Ty]>,
        fixed: Option<bool>,
        at: &[Id],
        given: usize,
    ) -> Option<&'a Value> {
        match res {
            Res::Values(ids, args, _) => {
                let id = self.choose(&ids, &args, values, fixed, at, given)?.1?;
                // A project can bring its own version of a library function.
                let def = self.def(id);
                if def["if"] == true && known::libc(text(&def["n"])) {
                    return None;
                }
                self.node(id)
            }
            other => self.denoted(other),
        }
    }

    fn target(&self, file: usize, row: usize) -> Option<&'a Value> {
        let facts = self.files[file].facts;
        let entry = &facts["exprs"][row];
        let scope = (file, number(&entry[1]));
        match text(&entry[0]) {
            "C" => self.target(file, number(&entry[1])),
            "T" => {
                let (path, tag) = (text(&entry[2]), entry[4] == 1);
                if !tag && self.replaced(file, path) {
                    return None;
                }
                let want = if tag { Want::Tag } else { Want::Type };
                self.denoted(self.path(scope, path, want)?)
            }
            "I" => {
                let path = text(&entry[2]);
                if self.replaced(file, path) {
                    return None;
                }
                match self.path(scope, path, Want::Value)? {
                    Res::Values(ids, ..) if self.def(ids[0])["k"] == "var" => {
                        self.node(unique(ids.into_iter())?)
                    }
                    other => self.function(other, None, None, &[], 0),
                }
            }
            "K" => {
                let callee = &facts["exprs"][number(&entry[1])];
                let at: Vec<Id> = rows(&entry[2]).map(|r| (file, number(r))).collect();
                let values: Vec<_> = at.iter().map(|&id| self.ty(id)).collect();
                match text(&callee[0]) {
                    "I" => {
                        let path = text(&callee[2]);
                        if self.replaced(file, path) {
                            return None;
                        }
                        let scope = (file, number(&callee[1]));
                        let found = self
                            .path(scope, path, Want::Value)
                            .or_else(|| self.associated(file, path, &values))?;
                        let given = rows(&callee[3]).count();
                        self.function(found, Some(&values), self.fixed(scope), &at, given)
                    }
                    "M" => {
                        let object =
                            self.object(self.ty((file, number(&callee[1]))), callee[3] == true)?;
                        let fixed = matches!(object, Ty::Const(_));
                        let Ty::Class(class, args) = bare(object) else {
                            return None;
                        };
                        // `p->Base::f()` names the class.
                        let name = text(&callee[2]);
                        let name = name.rsplit("::").next()?;
                        let found = self.in_class(class, &args, name, Want::Value, 0)?;
                        let given = rows(&callee[4]).count();
                        matches!(found, Res::Values(..))
                            .then(|| self.function(found, Some(&values), Some(fixed), &at, given))?
                    }
                    _ => None,
                }
            }
            "Q" => self.node(self.operated(file, entry)?.0?),
            "=" => match self.operated(file, &facts["exprs"][number(&entry[1])])? {
                (None, Some(class)) => self.node(class),
                _ => None,
            },
            _ => None,
        }
    }

    /// A function in the namespace of an argument.
    fn associated(&self, from: usize, name: &str, values: &[Ty]) -> Option<Res> {
        if name.contains("::") {
            return None;
        }
        values.iter().find_map(|value| {
            let mut ty = bare(value.clone());
            if let Ty::Ptr(inner) = ty {
                ty = bare(*inner);
            }
            let (Ty::Class(id, _) | Ty::Enum(id)) = ty else {
                return None;
            };
            let (space, _) = self.files[id.0].known.spaces[number(&self.def(id)["s"])].as_ref()?;
            self.in_space(from, space, name, Want::Value, 0)
        })
    }

    pub(super) fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let file = *self.paths.get(path)?;
        self.begin(file);
        let name = site["referenceName"].as_str()?;
        if site["referenceKind"] == "imports" {
            let target = *self.files[file].includes.get(name)?;
            return self.files[target].root.map(Hit::imported);
        }
        let node = self.target(file, site["cc"].as_u64()? as usize)?;
        let kind = node["kind"].as_str()?;
        match site["referenceKind"].as_str()? {
            "function_ref" => {
                return matches!(kind, "function" | "method").then_some(Hit {
                    node,
                    strategy: "function-ref",
                    confidence: 0.95,
                });
            }
            "calls" if matches!(kind, "variable" | "constant") => return None,
            _ => {}
        }
        if name.contains("::") {
            return Some(Hit::qualified(node));
        }
        if kind == "method" {
            return Some(Hit {
                node,
                strategy: "instance-method",
                confidence: 0.9,
            });
        }
        // Scope and includes select the target. Ranking supplies the reference
        // resolver's metadata when it agrees.
        let language = node["language"].as_str().unwrap_or_default();
        let confidence = match ranked(names, files, path, language, site, name) {
            Some((best, confidence)) if best["id"] == node["id"] => confidence,
            _ => 0.9,
        };
        Some(Hit {
            node,
            strategy: "exact-match",
            confidence,
        })
    }
}

/// Operators that only a class can define.
fn member_only(name: &str) -> bool {
    matches!(
        name,
        "operator=" | "operator[]" | "operator()" | "operator->"
    )
}

/// The type without a const at the top.
fn bare(ty: Ty) -> Ty {
    match ty {
        Ty::Const(inner) => bare(*inner),
        other => other,
    }
}

fn constant(ty: Ty) -> Ty {
    match ty {
        Ty::Const(_) | Ty::Unknown => ty,
        other => Ty::Const(Box::new(other)),
    }
}
