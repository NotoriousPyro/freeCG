// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Rust paths, types and method calls, resolved the way rustc scopes them.
//!
//! `facts` reads each file once and stores scopes, declarations and typed
//! expressions. `Index` joins the files into module trees and answers what a
//! path or method call denotes. Whatever the facts leave open stays unresolved:
//! several matching declarations, unknown receivers and external names.

use super::{nodes, parallel, ranked, unique, Files, Hit, Names};
use crate::value::Value;
use cargo::Packages;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

mod cargo;
pub(super) mod face;
mod facts;
mod known;
pub(crate) use cargo::annotate as annotate_cargo;
pub(crate) use facts::annotate;

/// Limits re-export chains and supertraits.
const MAX_DEPTH: usize = 24;
/// Limits how often globs are read again for the names that other globs give.
const MAX_ROUNDS: usize = 8;
/// Limits nested type evaluation, which uses the stack.
const MAX_NESTING: usize = 48;

/// (file, row) in one of the tables of `file["rust"]`.
type Id = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    /// Struct, enum or trait of the project. A trait stands for `dyn Trait`.
    Own(Id, Vec<Ty>),
    /// Last segment for the standard library, full path for other crates.
    Ext(String, Vec<Ty>),
    /// Generic parameter of a scope. `Self` is one inside a trait.
    Param(Id, String),
    Tuple(Vec<Ty>),
    Fn(Vec<Ty>, Box<Ty>),
    /// Several bounds, such as `dyn A + B`.
    Bounds(Vec<Ty>),
}

/// What a path denotes.
#[derive(Clone, Debug, PartialEq)]
enum Res {
    Module(Id),
    Def(Id),
    Variant(Id, String),
    Type(Ty),
    External(String),
}

#[derive(Clone)]
enum Found {
    Missing,
    Ambiguous,
    One(Res),
}

#[derive(Clone, Copy, PartialEq)]
enum Space {
    Types,
    Values,
}

/// Values of the generic parameters of an impl, and of `Self`.
#[derive(Default)]
struct Binding(Vec<(Id, String, Ty)>);

/// A method or associated function with its generic parameters.
struct Method {
    def: Id,
    binding: Binding,
    /// The trait it implements belongs to another crate.
    foreign: bool,
    /// Implemented for every type with some bound, or for references.
    general: bool,
}

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    nodes: HashMap<(u64, u64, &'a str), &'a Value>,
    /// Module that declares this file, if exactly one does.
    parent: Option<Id>,
    /// Root module of the crate, if the module tree reaches this file.
    root: Option<usize>,
}

/// What does not change while sites are resolved.
#[derive(Default)]
pub(super) struct Tables<'a> {
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    /// File of each `mod name;` declaration.
    modules: HashMap<Id, usize>,
    crates: HashMap<String, usize>,
    /// Crates that `Cargo.toml` names, by package. Files without one use `crates`.
    packages: Vec<HashMap<String, usize>>,
    package: Vec<Option<usize>>,
    /// Functions in impls by name: (impl, definition).
    functions: HashMap<&'a str, Vec<(Id, Id)>>,
    /// Whether an impl of them is for `&T`, and for `&mut T`.
    marks: HashMap<&'a str, [bool; 2]>,
    /// Functions in traits by name: (trait, definition).
    declared: HashMap<&'a str, Vec<(Id, Id)>>,
    trait_impls: Vec<Id>,
    /// What the globs of a scope lead to, a module or an enum, and whether they
    /// are public.
    globs: HashMap<Id, Vec<(Res, bool)>>,
    /// Traits that some scope of a file declares or imports.
    traits: Vec<HashSet<Id>>,
    /// Definitions that share a name in one scope, usually under different
    /// `cfg` attributes. Structs, enums and traits then count as one type, whose
    /// members are known, but none of the definitions is a target.
    twins: HashSet<Id>,
    /// Trait impls by the names of their associated types.
    associated: HashMap<&'a str, Vec<Id>>,
    /// Types in declarations, which code in other files can ask for.
    settled: HashMap<Id, Ty>,
    /// `functions`, `associated` and the impls of each trait by type.
    heads: Option<Heads<'a>>,
}

#[derive(Default)]
struct Heads<'a> {
    functions: HashMap<&'a str, Impls>,
    associated: HashMap<&'a str, Impls>,
    traits: HashMap<Id, OfTrait>,
}

/// Impls of a trait.
#[derive(Default)]
struct OfTrait {
    list: Vec<Id>,
    impls: Impls,
    /// Whether one is for `&T`, and for `&mut T`.
    marks: [bool; 2],
}

/// A type, or None while it is being computed.
#[derive(Clone)]
struct Known {
    ty: Option<Ty>,
    cyclic: bool,
}

/// Places in a list of impls, by the type they are for.
#[derive(Default)]
struct Impls {
    own: HashMap<Id, Vec<u32>>,
    external: HashMap<String, Vec<u32>>,
    other: Vec<u32>,
    /// For a parameter, which can be any type.
    general: Vec<u32>,
}

impl Impls {
    fn add(&mut self, ty: &Ty, at: usize) {
        let list = match ty {
            Ty::Unknown => return,
            Ty::Own(id, _) => self.own.entry(*id).or_default(),
            Ty::Ext(name, _) => match self.external.get_mut(name) {
                Some(list) => list,
                None => self.external.entry(name.clone()).or_default(),
            },
            Ty::Param(..) => &mut self.general,
            _ => &mut self.other,
        };
        list.push(at as u32);
    }

    /// The places of all that can match a type (see `Binding::unify`), in order.
    /// `None` if any can.
    fn matching(&self, ty: &Ty) -> Option<Vec<usize>> {
        let own = match ty {
            Ty::Unknown => return None,
            Ty::Own(id, _) => self.own.get(id),
            Ty::Ext(name, _) => self.external.get(name),
            Ty::Param(..) => None,
            _ => Some(&self.other),
        };
        let own = own.into_iter().flatten().chain(&self.general);
        let mut found: Vec<_> = own.map(|at| *at as usize).collect();
        found.sort_unstable();
        Some(found)
    }
}

/// The tables with the types found so far. A type does not depend on what was
/// asked before it. If its evaluation meets itself, the result depends on where
/// the cycle was entered. Such a type is known only until the end of the question.
/// Types in the code of a file are known while its sites are resolved, so that a
/// limit has the same effect wherever and whenever the file is resolved.
pub(super) struct Index<'a> {
    tables: Arc<Tables<'a>>,
    types: RefCell<HashMap<Id, Known>>,
    /// Types to forget after the question.
    passing: RefCell<Vec<Id>>,
    /// Names that were searched. Only results that no cycle has touched.
    names: RefCell<HashMap<(Id, String, bool, bool), Found>>,
    /// Names being searched.
    active: RefCell<HashSet<(Id, String, bool)>>,
    nesting: Cell<usize>,
    cyclic: Cell<bool>,
    /// Whether the limit was met.
    limited: Cell<bool>,
    /// The file whose sites are resolved.
    file: Cell<usize>,
}

impl<'a> std::ops::Deref for Index<'a> {
    type Target = Tables<'a>;
    fn deref(&self) -> &Tables<'a> {
        &self.tables
    }
}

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

fn join(directory: &str, name: &str) -> String {
    match (directory, name.strip_prefix("../")) {
        ("", _) => name.to_owned(),
        (_, Some(rest)) => join(self::directory(directory), rest),
        _ => format!("{directory}/{name}"),
    }
}

/// Files that Cargo compiles as the root of a target by default.
fn target_root(path: &str) -> bool {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let folder = parent.rsplit('/').next().unwrap_or_default();
    matches!(name, "lib.rs" | "main.rs" | "build.rs")
        || matches!(folder, "tests" | "examples" | "benches")
            && !directory(parent).ends_with("src")
            && !parent.starts_with("src/")
            && !parent.contains("/src/")
        || parent == "src/bin"
        || parent.ends_with("/src/bin")
}

impl<'a> Tables<'a> {
    fn new(files: &'a Files) -> Self {
        let mut index = Self::default();
        for (path, file) in files {
            let facts = &file["rust"];
            if !facts.is_object() {
                continue;
            }
            let number = index.files.len();
            index.paths.insert(path, number);
            index.files.push(File {
                path,
                facts,
                nodes: nodes(file)
                    .filter(|n| n["kind"] != "import" && n["kind"] != "file")
                    .filter_map(|n| {
                        let line = n["startLine"].as_u64()?;
                        Some(((line, n["startColumn"].as_u64()?, n["name"].as_str()?), n))
                    })
                    .collect(),
                parent: None,
                root: None,
            });
        }
        let packages = Packages::new(files);
        index.link(&packages);
        index.name_crates();
        index.name_packages(&packages);
        for (file, entry) in index.files.iter().enumerate() {
            let defs = &entry.facts["defs"];
            for scope in rows(&entry.facts["scopes"]) {
                let mut named: HashMap<_, Vec<_>> = HashMap::new();
                for def in rows(&scope["def"])
                    .map(number)
                    .filter(|&d| defs[d]["k"] != "mod")
                {
                    let value = matches!(text(&defs[def]["k"]), "fn" | "const");
                    named
                        .entry((text(&defs[def]["n"]), value))
                        .or_default()
                        .push((file, def));
                }
                index
                    .twins
                    .extend(named.into_values().filter(|n| n.len() > 1).flatten());
            }
            for (row, item) in rows(&entry.facts["impls"]).enumerate() {
                if item["r"] != 0 {
                    index.trait_impls.push((file, row));
                    for (name, _) in item["as"].as_object().into_iter().flat_map(|a| a.iter()) {
                        index.associated.entry(name).or_default().push((file, row));
                    }
                }
                for def in rows(&item["fns"]).map(number) {
                    let list = index.functions.entry(text(&defs[def]["n"])).or_default();
                    list.push(((file, row), (file, def)));
                    if let Some(mutable) = item["mut"].as_bool() {
                        let marks = index.marks.entry(text(&defs[def]["n"])).or_default();
                        marks[usize::from(mutable)] = true;
                    }
                }
            }
            for (row, item) in rows(defs).enumerate().filter(|(_, d)| d["k"] == "trait") {
                for def in rows(&item["fns"]).map(number) {
                    let list = index.declared.entry(text(&defs[def]["n"])).or_default();
                    list.push(((file, row), (file, def)));
                }
            }
        }
        index
    }

    fn heads(&self) -> Heads<'a> {
        let ty = |(file, row): Id, key: &str| {
            let row = number(&self.files[file].facts["impls"][row][key]);
            self.settled.get(&(file, row)).unwrap_or(&Ty::Unknown)
        };
        let mut heads = Heads::default();
        // Short lists are searched one by one.
        for (name, list) in self.functions.iter().filter(|(_, l)| l.len() > 8) {
            let impls = heads.functions.entry(name).or_default();
            for (at, (id, _)) in list.iter().enumerate() {
                impls.add(ty(*id, "t"), at);
            }
        }
        for (name, list) in &self.associated {
            let impls = heads.associated.entry(name).or_default();
            for (at, id) in list.iter().enumerate() {
                impls.add(ty(*id, "t"), at);
            }
        }
        for id in &self.trait_impls {
            if let Ty::Own(of, _) = ty(*id, "r") {
                let own = heads.traits.entry(*of).or_default();
                own.impls.add(ty(*id, "t"), own.list.len());
                own.list.push(*id);
                if let Some(mutable) = self.files[id.0].facts["impls"][id.1]["mut"].as_bool() {
                    own.marks[usize::from(mutable)] = true;
                }
            }
        }
        heads
    }

    /// Follow `mod` declarations from the crate roots.
    fn link(&mut self, packages: &Packages<'a>) {
        let named = packages
            .all()
            .flat_map(|p| p.roots().chain([p.library().0]));
        let named: HashSet<_> = named.collect();
        let mut roots: Vec<_> = (0..self.files.len())
            .filter(|&f| target_root(self.files[f].path) || named.contains(self.files[f].path))
            .collect();
        let mut claims: HashMap<usize, Vec<Id>> = HashMap::new();
        let mut seen = HashSet::new();
        for pass in 0..2 {
            let mut pending: Vec<_> = roots.iter().map(|&f| (f, f)).collect();
            while let Some((file, root)) = pending.pop() {
                if !seen.insert(file) {
                    continue;
                }
                let children = self.children(file, file == root);
                // A file outside Cargo's layout is a crate only if it has modules.
                if pass == 0 || !children.is_empty() {
                    self.files[file].root = Some(root);
                }
                for &(def, scope, child) in &children {
                    // Alternatives of `cfg_attr(.., path = "..")` share a parent.
                    if children.iter().filter(|c| c.0 == def).count() == 1 {
                        self.modules.insert((file, def), child);
                    }
                    claims.entry(child).or_default().push((file, scope));
                    pending.push((child, root));
                }
            }
            roots = (0..self.files.len())
                .filter(|f| !seen.contains(f))
                .collect();
        }
        for (file, mut claims) in claims {
            // `lib.rs` and `main.rs` can both own a module. Two declarations in
            // one place only differ in their attributes.
            claims.dedup();
            match claims.as_slice() {
                [only] => self.files[file].parent = Some(*only),
                _ => self.files[file].root = None,
            }
        }
        // Modules below a shared module do not know their crate either.
        for file in 0..self.files.len() {
            let mut at = file;
            for _ in 0..MAX_DEPTH {
                match self.files[at].parent {
                    Some((parent, _)) => at = parent,
                    None => break,
                }
            }
            if self.files[at].root.is_none() {
                self.files[file].root = None;
            }
        }
    }

    /// Files of the `mod name;` declarations: (definition, scope, file).
    fn children(&self, file: usize, root: bool) -> Vec<(usize, usize, usize)> {
        let File { path, facts, .. } = &self.files[file];
        let base = directory(path);
        let stem = path[base.len()..]
            .trim_start_matches('/')
            .trim_end_matches(".rs");
        let own = if root || stem == "mod" {
            base.to_owned()
        } else {
            join(base, stem)
        };
        let scopes = &facts["scopes"];
        let mut found = Vec::new();
        for (scope, entry) in rows(scopes).enumerate() {
            for def in rows(&entry["def"]).map(number) {
                let item = &facts["defs"][def];
                if item["k"] != "mod" || !item["s"].is_null() {
                    continue;
                }
                let mut directory = own.clone();
                let mut names = Vec::new();
                let mut at = scope;
                while at != 0 {
                    names.extend(rows(&facts["defs"]).find(|d| d["k"] == "mod" && d["s"] == at));
                    at = number(&scopes[at]["p"]);
                }
                for name in names.iter().rev() {
                    directory = join(&directory, text(&name["n"]));
                }
                let name = text(&item["n"]);
                let files = ["", "/mod"].map(|end| join(&directory, &format!("{name}{end}.rs")));
                let files = files.iter().filter_map(|c| self.paths.get(c.as_str()));
                let usual = unique(files).copied();
                if let Some(paths) = item["path"].as_array() {
                    if paths.iter().any(|p| p == "") {
                        found.extend(usual.map(|child| (def, scope, child)));
                    }
                    let paths = paths.iter().filter(|p| *p != "");
                    let paths = paths.map(|p| text(p).trim_start_matches("./"));
                    let files = paths.filter_map(|p| self.paths.get(join(base, p).as_str()));
                    if scope == 0 {
                        found.extend(files.map(|&child| (def, scope, child)));
                    }
                    continue;
                }
                found.extend(usual.map(|child| (def, scope, child)));
            }
        }
        found
    }

    /// Crates by the names that the manifests have for them.
    fn name_packages(&mut self, packages: &Packages<'a>) {
        let mut known: HashMap<String, usize> = HashMap::new();
        for file in &self.files {
            let Some(package) = packages.of(file.path) else {
                self.package.push(None);
                continue;
            };
            let own = package.library().0;
            let next = self.packages.len();
            let number = *known.entry(own).or_insert(next);
            if number == next {
                let visible = packages.visible(package).into_iter();
                let visible = visible.filter_map(|(n, p)| Some((n, *self.paths.get(p.as_str())?)));
                self.packages.push(visible.collect());
            }
            self.package.push(Some(number));
        }
    }

    /// Root file of a crate by its name in the code of a file.
    fn named_crate(&self, file: usize, name: &str) -> Option<usize> {
        let Some(package) = self.package[file] else {
            return self.crates.get(name).copied();
        };
        self.packages[package].get(name).copied()
    }

    /// Without `Cargo.toml`, crate names come from crate
    /// directories. `tools/core` holds `acme_core` if the sources also use the
    /// prefix `acme_` for another crate next to it, and `core` otherwise. A
    /// library that uses the latter name itself means a different crate.
    fn name_crates(&mut self) {
        let mut heads: HashMap<&str, HashSet<Option<usize>>> = HashMap::new();
        for file in &self.files {
            let scopes = rows(&file.facts["scopes"]).flat_map(|scope| {
                let uses = rows(&scope["use"]).map(|u| &u[1]);
                uses.chain(rows(&scope["glob"]).map(|g| &g[0]))
            });
            let paths = rows(&file.facts["exprs"])
                .filter(|r| r[0] == "P" || r[0] == "T")
                .map(|r| &r[2])
                .filter(|p| text(p).contains("::"));
            for path in scopes.chain(paths) {
                let path = text(path).trim_start_matches(':');
                let head = path.split("::").next().unwrap_or(path);
                heads.entry(head).or_default().insert(file.root);
            }
        }
        let mut groups: HashMap<&str, Vec<(String, usize)>> = HashMap::new();
        for (number, file) in self.files.iter().enumerate() {
            if let Some(package) = file.path.strip_suffix("/src/lib.rs") {
                let name = package
                    .rsplit('/')
                    .next()
                    .unwrap_or(package)
                    .replace('-', "_");
                groups
                    .entry(directory(package))
                    .or_default()
                    .push((name, number));
            }
        }
        let mut found: HashMap<String, Vec<usize>> = HashMap::new();
        for crates in groups.values() {
            let mut families: HashMap<&str, usize> = HashMap::new();
            for (name, _) in crates {
                for prefix in heads
                    .keys()
                    .filter_map(|head| head.strip_suffix(name.as_str()))
                {
                    if prefix.ends_with('_') {
                        *families.entry(prefix).or_default() += 1;
                    }
                }
            }
            families.retain(|_, count| *count > 1);
            for (name, file) in crates {
                for prefix in families.keys() {
                    found
                        .entry(format!("{prefix}{name}"))
                        .or_default()
                        .push(*file);
                }
                let own = heads
                    .get(name.as_str())
                    .is_some_and(|r| r.contains(&Some(*file)));
                if !own && families.keys().all(|prefix| name.starts_with(prefix)) {
                    found.entry(name.clone()).or_default().push(*file);
                }
            }
        }
        for (name, files) in found {
            if let [only] = files[..] {
                self.crates.insert(name, only);
            }
        }
    }
}

/// Rows of the types that the impls of a file name, or its other declarations.
fn declared_rows(facts: &Value, impls: bool) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut add = |value: &Value| {
        found.insert(number(value));
    };
    let fields = |fields: &Value, add: &mut dyn FnMut(&Value)| {
        let fields = fields.as_object().into_iter().flat_map(|f| f.iter());
        fields.for_each(|(_, row)| add(row));
    };
    for item in rows(&facts["impls"]) {
        if impls {
            add(&item["t"]);
            add(&item["r"]);
        } else {
            fields(&item["as"], &mut add);
        }
    }
    if !impls {
        for def in rows(&facts["defs"]) {
            rows(&def["a"]).chain(rows(&def["sup"])).for_each(&mut add);
            add(&def["r"]);
            add(&def["t"]);
            fields(&def["f"], &mut add);
            let variants = def["v"].as_object().into_iter().flat_map(|v| v.iter());
            variants.for_each(|(_, variant)| fields(&variant["f"], &mut add));
        }
        for scope in rows(&facts["scopes"]) {
            add(&scope["self"]);
            let bounds = rows(&scope["gen"]).flat_map(|g| rows(&g[1]));
            bounds.for_each(&mut add);
        }
    }
    found.remove(&0);
    found
}

impl<'a> Index<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let sole = "the tables have one user";
        let mut tables = Arc::new(Tables::new(files));
        let all: Vec<usize> = (0..tables.files.len()).collect();
        let scopes =
            |index: &Self, file: usize| 0..rows(&index.files[file].facts["scopes"]).count();
        // A glob can lead to the name of another one.
        for _ in 0..MAX_ROUNDS {
            let found = Self::each(&tables, &all, |index, file| {
                let globs =
                    scopes(index, file).map(|scope| ((file, scope), index.leads((file, scope))));
                globs
                    .filter(|(_, globs)| !globs.is_empty())
                    .collect::<Vec<_>>()
            });
            let found = found.into_iter().flatten().collect();
            let own = Arc::get_mut(&mut tables).expect(sole);
            if std::mem::replace(&mut own.globs, found) == own.globs {
                break;
            }
        }
        let own = Self::each(&tables, &all, |index, file| {
            let traits = scopes(index, file).map(|scope| index.own_traits((file, scope)));
            traits.collect::<Vec<_>>()
        });
        let traits = parallel::map(&all, |&file| {
            let mut open: Vec<Id> = (0..own[file].len()).map(|scope| (file, scope)).collect();
            let (mut seen, mut traits) = (HashSet::new(), HashSet::new());
            while let Some(scope) = open.pop() {
                if seen.insert(scope) {
                    traits.extend(&own[scope.0][scope.1]);
                    let globs = tables.globs.get(&scope).into_iter().flatten();
                    open.extend(globs.filter_map(|(res, _)| match res {
                        Res::Module(module) => Some(*module),
                        _ => None,
                    }));
                }
            }
            traits
        });
        Arc::get_mut(&mut tables).expect(sole).traits = traits;
        // All other types can depend on those of the impls.
        for impls in [true, false] {
            let found = Self::each(&tables, &all, |index, file| {
                let rows = declared_rows(index.files[file].facts, impls).into_iter();
                let rows = rows.map(|row| (file, row));
                let rows = rows.filter(|id| !index.settled.contains_key(id));
                let types = rows.map(|id| {
                    let ty = index.ty(id);
                    index.pass();
                    (id, ty)
                });
                types.collect::<Vec<_>>()
            });
            let own = Arc::get_mut(&mut tables).expect(sole);
            own.settled.extend(found.into_iter().flatten());
            if impls {
                own.heads = Some(own.heads());
            }
        }
        Self::over(tables)
    }

    /// Run `work` for all files, on several threads.
    fn each<R: Send>(
        tables: &Arc<Tables<'a>>,
        files: &[usize],
        work: impl Fn(&Self, usize) -> R + Sync,
    ) -> Vec<R> {
        let new = || Self::over(tables.clone());
        let run = |index: &mut Self, file: &usize| {
            index.limited.set(false);
            let found = work(index, *file);
            index.pass();
            (found, index.limited.get())
        };
        let mut found = parallel::map_with(files, new, run);
        // Then the result depends on what is known. One thread always knows the same.
        if found.iter().any(|(_, limited)| *limited) {
            let mut index = new();
            found = files.iter().map(|file| run(&mut index, file)).collect();
        }
        found.into_iter().map(|(found, _)| found).collect()
    }

    /// Tells apart what names of crates mean, which the code of all files decides.
    pub(super) fn crates(&self) -> u64 {
        let own = self.crates.iter();
        let mut own: Vec<_> = own.map(|(n, f)| (n, self.files[*f].path)).collect();
        own.sort_unstable();
        let mut hash = DefaultHasher::new();
        own.hash(&mut hash);
        hash.finish()
    }

    /// Start with nothing but the tables.
    pub(super) fn over(tables: Arc<Tables<'a>>) -> Self {
        Self {
            tables,
            types: RefCell::default(),
            passing: RefCell::default(),
            names: RefCell::default(),
            active: RefCell::default(),
            nesting: Cell::default(),
            cyclic: Cell::default(),
            limited: Cell::default(),
            file: Cell::new(usize::MAX),
        }
    }

    pub(super) fn tables(&self) -> &Arc<Tables<'a>> {
        &self.tables
    }

    /// Forget what depends on where a cycle was entered.
    fn pass(&self) {
        let mut types = self.types.borrow_mut();
        for id in self.passing.borrow_mut().drain(..) {
            types.remove(&id);
        }
        self.cyclic.set(false);
    }

    // Names and paths

    fn def(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["defs"][row]
    }

    fn scope(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["scopes"][row]
    }

    fn outer(&self, (file, row): Id) -> Id {
        (file, number(&self.scope((file, row))["p"]))
    }

    /// The module that contains a scope.
    fn module(&self, mut scope: Id) -> Id {
        while scope.1 != 0 && self.scope(scope)["m"] != true {
            scope = self.outer(scope);
        }
        scope
    }

    fn above(&self, module: Id) -> Option<Id> {
        if module.1 == 0 {
            self.files[module.0].parent.map(|scope| self.module(scope))
        } else {
            Some(self.module(self.outer(module)))
        }
    }

    /// Private names of a module are visible in the module and below it.
    fn sees_private(&self, from: Id, module: Id) -> bool {
        let mut at = Some(self.module(from));
        for _ in 0..MAX_DEPTH {
            match at {
                Some(own) if own == module => return true,
                Some(own) => at = self.above(own),
                None => return false,
            }
        }
        false
    }

    fn declaration(&self, id: Id) -> Option<Res> {
        let def = self.def(id);
        if def["k"] != "mod" {
            return Some(Res::Def(id));
        }
        match def["s"].as_u64() {
            Some(scope) => Some(Res::Module((id.0, scope as usize))),
            None => self.modules.get(&id).map(|&file| Res::Module((file, 0))),
        }
    }

    /// Whether the private names of a scope can be used in another.
    fn opens(&self, scope: Id, from: Id) -> bool {
        self.scope(scope)["m"] != true || self.sees_private(from, scope)
    }

    /// A name that one scope declares, imports or takes from a glob.
    fn within(&self, scope: Id, name: &str, space: Space, from: Id, depth: usize) -> Found {
        if depth > MAX_DEPTH {
            self.limited.set(true);
            self.cyclic.set(true);
            return Found::Missing;
        }
        let private = self.opens(scope, from);
        let key = (scope, name.to_owned(), space == Space::Types, private);
        if let Some(found) = self.names.borrow().get(&key) {
            return found.clone();
        }
        let active = (scope, name.to_owned(), space == Space::Types);
        if !self.active.borrow_mut().insert(active.clone()) {
            // A search that began elsewhere would not have ended here.
            self.cyclic.set(true);
            return Found::Missing;
        }
        let before = self.cyclic.replace(false);
        let own = self.named(scope, name, space, private, depth);
        let found = own.unwrap_or_else(|| self.through_globs(scope, name, space, private, depth));
        self.active.borrow_mut().remove(&active);
        if !self.cyclic.get() {
            self.names.borrow_mut().insert(key, found.clone());
        }
        self.cyclic.set(before || self.cyclic.get());
        found
    }

    /// A name that one scope declares or imports.
    fn named(
        &self,
        scope: Id,
        name: &str,
        space: Space,
        private: bool,
        depth: usize,
    ) -> Option<Found> {
        let entry = self.scope(scope);
        let own = rows(&entry["def"])
            .map(|d| (scope.0, number(d)))
            .filter(|&id| {
                let def = self.def(id);
                def["n"] == name
                    && (private || def["pub"] == true)
                    && match text(&def["k"]) {
                        "fn" | "const" => space == Space::Values,
                        "struct" => space == Space::Types || def["tuple"] == true,
                        _ => space == Space::Types,
                    }
            });
        let mut own: Vec<_> = own.map(|id| (id, self.declaration(id))).collect();
        let one_type = |id: Id| {
            self.twins.contains(&id)
                && matches!(text(&self.def(id)["k"]), "struct" | "enum" | "trait")
        };
        own.dedup_by(|a, b| a.1 == b.1 || one_type(a.0) && one_type(b.0));
        if let Some((id, res)) = own.pop() {
            // A type can replace an import of its name under another `cfg`. The
            // import of a name that a trait has is usually its derive macro.
            if matches!(text(&self.def(id)["k"]), "struct" | "enum" | "alias")
                && space == Space::Types
                && rows(&entry["use"]).any(|u| u[0] == name)
            {
                return Some(Found::Ambiguous);
            }
            return Some(match res {
                Some(res) if own.is_empty() => Found::One(res),
                _ => Found::Ambiguous,
            });
        }
        let mut found: Vec<Res> = Vec::new();
        let mut bound = false;
        for import in rows(&entry["use"]).filter(|u| u[0] == name && (private || u[2] == true)) {
            bound = true;
            if let Some(res) = self.path(scope, text(&import[1]), space, depth + 1) {
                if !found.contains(&res) {
                    found.push(res);
                }
            }
        }
        bound.then(|| match (found.pop(), found.is_empty()) {
            (Some(res), true) => Found::One(res),
            _ => Found::Ambiguous,
        })
    }

    /// A name that a scope has from its globs, or from those of their modules.
    fn through_globs(
        &self,
        scope: Id,
        name: &str,
        space: Space,
        private: bool,
        depth: usize,
    ) -> Found {
        let mut found: Vec<Res> = Vec::new();
        let mut seen = HashSet::from([(scope, private)]);
        let mut open = vec![(scope, private)];
        while let Some((scope, private)) = open.pop() {
            let globs = self.globs.get(&scope).into_iter().flatten();
            for (res, _) in globs.filter(|(_, public)| private || *public) {
                let res = match res {
                    Res::Module(module) => {
                        let private = self.opens(*module, scope);
                        if !seen.insert((*module, private)) {
                            continue;
                        }
                        match self.named(*module, name, space, private, depth + 1) {
                            Some(Found::One(res)) => Some(res),
                            Some(_) => return Found::Ambiguous,
                            None => {
                                open.push((*module, private));
                                None
                            }
                        }
                    }
                    Res::Def(id) => self.variant(*id, name),
                    _ => None,
                };
                if let Some(res) = res.filter(|res| !found.contains(res)) {
                    found.push(res);
                }
            }
        }
        match (found.pop(), found.is_empty()) {
            (Some(res), true) => Found::One(res),
            (None, _) => Found::Missing,
            _ => Found::Ambiguous,
        }
    }

    /// What the globs of a scope lead to, as far as other globs are known.
    fn leads(&self, scope: Id) -> Vec<(Res, bool)> {
        let globs = rows(&self.scope(scope)["glob"]).filter_map(|glob| {
            let res = self.path(scope, text(&glob[0]), Space::Types, 1)?;
            matches!(res, Res::Module(_) | Res::Def(_)).then_some((res, glob[1] == true))
        });
        globs.collect()
    }

    fn variant(&self, id: Id, name: &str) -> Option<Res> {
        self.def(id)["v"][name]
            .is_object()
            .then(|| Res::Variant(id, name.to_owned()))
    }

    /// Look a name up from a scope outwards, then among crates and the prelude.
    fn lookup(&self, start: Id, name: &str, space: Space, depth: usize) -> Found {
        let mut scope = start;
        loop {
            let entry = self.scope(scope);
            if space == Space::Types && rows(&entry["gen"]).any(|g| g[0] == name) {
                return Found::One(Res::Type(Ty::Param(scope, name.to_owned())));
            }
            if name == "Self" {
                if entry["trait"].is_u64() {
                    return Found::One(Res::Type(Ty::Param(scope, name.to_owned())));
                }
                if let Some(row) = entry["self"].as_u64() {
                    return Found::One(Res::Type(self.ty((scope.0, row as usize))));
                }
            }
            match self.within(scope, name, space, start, depth) {
                Found::Missing => {}
                found => return found,
            }
            if scope.1 == 0 || entry["m"] == true {
                break;
            }
            scope = self.outer(scope);
        }
        if space == Space::Types {
            if let Some(file) = self.named_crate(start.0, name) {
                return Found::One(Res::Module((file, 0)));
            }
        }
        if known::prelude(name) {
            return Found::One(Res::External(format!("std::{name}")));
        }
        Found::Missing
    }

    fn path(&self, scope: Id, path: &str, space: Space, depth: usize) -> Option<Res> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut parts = path.split("::").peekable();
        let first = parts.next()?;
        let mut module = self.module(scope);
        let mut current = match first {
            "crate" => Res::Module((self.files[scope.0].root?, 0)),
            "self" if parts.peek().is_some() => Res::Module(module),
            "super" => {
                module = self.above(module)?;
                while parts.next_if_eq(&"super").is_some() {
                    module = self.above(module)?;
                }
                Res::Module(module)
            }
            "" => match self.named_crate(scope.0, parts.next()?) {
                Some(file) => Res::Module((file, 0)),
                None => Res::External(path.trim_start_matches(':').to_owned()),
            },
            _ => {
                let last = parts.peek().is_none();
                let space = if last { space } else { Space::Types };
                match self.lookup(scope, first, space, depth) {
                    Found::One(res) => res,
                    // Every known crate was considered, so this one is external.
                    Found::Missing if !last => return Some(Res::External(path.to_owned())),
                    _ => return None,
                }
            }
        };
        while let Some(name) = parts.next() {
            let space = if parts.peek().is_none() {
                space
            } else {
                Space::Types
            };
            current = self.member(scope, current, name, space, depth)?;
        }
        Some(current)
    }

    fn member(&self, from: Id, owner: Res, name: &str, space: Space, depth: usize) -> Option<Res> {
        let ty = match owner {
            Res::Module(module) => {
                return match self.within(module, name, space, from, depth + 1) {
                    Found::One(res) => Some(res),
                    _ => None,
                }
            }
            Res::External(path) => return Some(Res::External(format!("{path}::{name}"))),
            Res::Variant(..) => return None,
            Res::Def(id) => self.declared_type(id)?,
            Res::Type(ty) => ty,
        };
        if let Ty::Own(id, _) = &ty {
            if let Some(variant) = self.variant(*id, name) {
                return Some(variant);
            }
        }
        if space == Space::Types {
            return self.associated(&ty, None, name).map(Res::Type);
        }
        self.function(&ty, name, from.0)
            .ok()?
            .map(|method| Res::Def(method.def))
    }

    /// Type that a definition names, with its own parameters as arguments.
    fn declared_type(&self, id: Id) -> Option<Ty> {
        let def = self.def(id);
        match text(&def["k"]) {
            "struct" | "enum" | "trait" => Some(Ty::Own(id, vec![])),
            "alias" => Some(self.ty((id.0, number(&def["t"])))),
            _ => None,
        }
    }

    // Types

    fn ty(&self, id: Id) -> Ty {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        if let Some(ty) = self.settled.get(&id) {
            return ty.clone();
        }
        if let Some(Known { ty, cyclic }) = self.types.borrow().get(&id) {
            if *cyclic || ty.is_none() {
                self.cyclic.set(true);
            }
            return ty.clone().unwrap_or(Ty::Unknown);
        }
        if self.nesting.get() > MAX_NESTING {
            self.limited.set(true);
            self.cyclic.set(true);
            return Ty::Unknown;
        }
        let known = |ty, cyclic| self.types.borrow_mut().insert(id, Known { ty, cyclic });
        known(None, true);
        let before = self.cyclic.replace(false);
        self.nesting.set(self.nesting.get() + 1);
        let ty = self.compute(id).unwrap_or(Ty::Unknown);
        self.nesting.set(self.nesting.get() - 1);
        known(Some(ty.clone()), self.cyclic.get());
        if self.cyclic.get() {
            self.passing.borrow_mut().push(id);
        }
        self.cyclic.set(before || self.cyclic.get());
        ty
    }

    /// Type of a receiver. Long call chains are evaluated from their start.
    fn receiver(&self, (file, mut row): Id) -> Ty {
        let exprs = &self.files[file].facts["exprs"];
        let mut chain = vec![row];
        let known = |id| self.settled.contains_key(&id) || self.types.borrow().contains_key(&id);
        while !known((file, row)) {
            let entry = &exprs[row];
            let nested = [
                "M", "F", "C", "?", "W", "I", "R", "E", "#", "A", "B", "V", "<", "D",
            ];
            let next = number(&entry[1]);
            // Rows only refer to earlier rows.
            if !nested.contains(&text(&entry[0])) || next >= row {
                break;
            }
            row = next;
            chain.push(row);
        }
        chain
            .into_iter()
            .rev()
            .fold(Ty::Unknown, |_, row| self.ty((file, row)))
    }

    fn compute(&self, (file, row): Id) -> Option<Ty> {
        let facts = self.files[file].facts;
        let row = &facts["exprs"][row];
        let at = |i: usize| self.ty((file, number(&row[i])));
        let list = |i: usize| {
            rows(&row[i])
                .map(|r| self.ty((file, number(r))))
                .collect::<Vec<_>>()
        };
        Some(match text(&row[0]) {
            // Path in a type position.
            "T" => {
                let res = self.path((file, number(&row[1])), text(&row[2]), Space::Types, 0);
                self.typed(res?, list(3))?
            }
            "X" => Ty::Ext(text(&row[1]).to_owned(), list(2)),
            "(" => Ty::Tuple(list(1)),
            "K" => Ty::Fn(list(1), Box::new(at(2))),
            "+" => {
                let own: Vec<_> = list(1).into_iter().filter(|t| *t != Ty::Unknown).collect();
                match <[Ty; 1]>::try_from(own) {
                    Ok([only]) => only,
                    Err(own) => Ty::Bounds(own),
                }
            }
            // Path in a value position.
            "P" => match self.path((file, number(&row[1])), text(&row[2]), Space::Values, 0)? {
                Res::Def(id) => match text(&self.def(id)["k"]) {
                    "fn" => self.signature(id, &Binding::default()),
                    "const" => self.ty((id.0, number(&self.def(id)["t"]))),
                    _ => Ty::Own(id, vec![]),
                },
                Res::Variant(id, _) => Ty::Own(id, vec![]),
                _ => return None,
            },
            // Name behind an explicit type, `<T as Trait>::Name`.
            "Q" => {
                let via = (row[3] != 0).then(|| at(3));
                match self.associated(&at(1), via.as_ref(), text(&row[2])) {
                    Some(ty) => ty,
                    None => {
                        let method = self.qualified(&at(1), via.as_ref(), text(&row[2]), file)?;
                        self.signature(method.def, &method.binding)
                    }
                }
            }
            "C" => self.called((file, number(&row[1])), at(2))?,
            "M" => self.returned(&at(1), text(&row[2]), (&at(3), &at(4)), file)?,
            "F" => self.field(&at(1), text(&row[2]))?,
            "V" => {
                let scope = (file, number(&row[2]));
                self.payload(at(1), scope, text(&row[3]), text(&row[4]))?
            }
            "#" => match self.pointee(at(1)) {
                Ty::Tuple(types) => types.into_iter().nth(number(&row[2]))?,
                _ => return None,
            },
            "?" => match at(1) {
                Ty::Ext(name, args) if matches!(name.as_str(), "Option" | "Result") => {
                    args.into_iter().next()?
                }
                _ => return None,
            },
            // An async function already has the type of its output.
            "W" => {
                let ty = self.pointee(at(1));
                let bounds = [vec![ty.clone()], self.bounds(&ty)].concat();
                let output = bounds.into_iter().find_map(|bound| match bound {
                    Ty::Ext(name, args) if name == "Future" => args.into_iter().next(),
                    _ => None,
                });
                output.unwrap_or(ty)
            }
            "I" => match self.pointee(at(1)) {
                Ty::Ext(name, args) => known::index(&name, args)?,
                own => self.associated(&own, Some(&Ty::Ext("Index".into(), vec![])), "Output")?,
            },
            "R" => match self.pointee(at(1)) {
                Ty::Ext(name, args) => known::slice(&name, args)?,
                own => self.associated(&own, Some(&Ty::Ext("Index".into(), vec![])), "Output")?,
            },
            // The second `*` reaches the target of a pointer behind `&self`.
            "D" => match (at(1), number(&row[2])) {
                (Ty::Ext(name, args), _) if name == "*" => args.into_iter().next()?,
                (ty, 1) => ty,
                (ty, _) => self.deref(&ty).unwrap_or(ty),
            },
            "<" => known::collected(at(1), at(2)),
            "E" => self.element(at(1))?,
            // Parameter `n` of a closure passed to a method or a function.
            "A" => {
                let (n, name) = (number(&row[4]), text(&row[2]));
                let mut receiver = Some(at(1));
                for _ in 0..MAX_DEPTH {
                    let ty = receiver?;
                    if let Some(method) = self.function(&ty, name, file).ok()? {
                        return self.parameter(&method, number(&row[3]), n);
                    }
                    let ty = self.iterated(ty);
                    if let Ty::Ext(kind, args) = &ty {
                        if let Some(ty) = known::closure(kind, args, name, n, &at(5)) {
                            return Some(ty);
                        }
                    }
                    receiver = self.deref(&ty);
                }
                return None;
            }
            "B" => {
                let method = self.callee((file, number(&row[1])))?;
                self.parameter(&method, number(&row[2]), number(&row[3]))?
            }
            "=" => known::fill(at(1), &at(2)),
            // Branches agree unless one of them is a trait object.
            "|" => list(1).into_iter().find(|t| *t != Ty::Unknown)?,
            _ => return None,
        })
    }

    fn typed(&self, res: Res, args: Vec<Ty>) -> Option<Ty> {
        match res {
            Res::Def(id) if self.def(id)["k"] == "alias" => {
                let binding = self.arguments(id, &args);
                Some(binding.apply(self.declared_type(id)?))
            }
            Res::Def(id) => match self.declared_type(id)? {
                Ty::Own(id, _) => Some(Ty::Own(id, args)),
                ty => Some(ty),
            },
            Res::Type(ty) => Some(ty),
            Res::External(path) => Some(Ty::Ext(known::name(&path), args)),
            Res::Variant(id, _) => Some(Ty::Own(id, args)),
            Res::Module(_) => None,
        }
    }

    /// Bind the generic parameters of a definition to explicit arguments.
    fn arguments(&self, id: Id, args: &[Ty]) -> Binding {
        let scope = (id.0, number(&self.def(id)["s"]));
        let names = rows(&self.scope(scope)["gen"]).map(|g| text(&g[0]).to_owned());
        Binding(
            names
                .zip(args.iter().cloned())
                .map(|(name, ty)| (scope, name, ty))
                .collect(),
        )
    }

    fn signature(&self, id: Id, binding: &Binding) -> Ty {
        let def = self.def(id);
        let row = |r: &Value| binding.apply(self.ty((id.0, number(r))));
        Ty::Fn(rows(&def["a"]).map(row).collect(), Box::new(row(&def["r"])))
    }

    fn result(&self, method: &Method) -> Ty {
        let def = self.def(method.def);
        method
            .binding
            .apply(self.ty((method.def.0, number(&def["r"]))))
    }

    /// Function that a path row names, if it is one of the project.
    fn callee(&self, (file, row): Id) -> Option<Method> {
        let facts = self.files[file].facts;
        let row = &facts["exprs"][row];
        let at = |i: usize| self.ty((file, number(&row[i])));
        match text(&row[0]) {
            "P" => {
                let (scope, path) = ((file, number(&row[1])), text(&row[2]));
                // `Type::name` binds the parameters of the impl.
                if let Some((owner, name)) = path.rsplit_once("::") {
                    let owner = self.path(scope, owner, Space::Types, 0);
                    let owner = match owner {
                        Some(Res::Def(id)) => self.declared_type(id),
                        Some(Res::Type(ty)) => Some(ty),
                        _ => None,
                    };
                    if let Some(owner) = owner {
                        return self.function(&owner, name, file).ok()?;
                    }
                }
                match self.path(scope, path, Space::Values, 0)? {
                    Res::Def(def) if self.def(def)["k"] == "fn" => Some(Method {
                        def,
                        binding: Binding::default(),
                        foreign: false,
                        general: false,
                    }),
                    _ => None,
                }
            }
            "Q" => {
                let via = (row[3] != 0).then(|| at(3));
                self.qualified(&at(1), via.as_ref(), text(&row[2]), file)
            }
            _ => None,
        }
    }

    /// `Trait::name(value)` means the implementation for the type of `value`.
    fn invoked(&self, callee: Id, first: Id) -> Option<Method> {
        let method = self.callee(callee)?;
        let row = &self.files[callee.0].facts["exprs"][callee.1];
        let Some((owner, name)) = text(&row[2]).rsplit_once("::").filter(|_| row[0] == "P") else {
            return Some(method);
        };
        match self.path((callee.0, number(&row[1])), owner, Space::Types, 0) {
            Some(Res::Def(id)) if self.def(id)["k"] == "trait" => {
                match self.pointee(self.receiver(first)) {
                    Ty::Unknown => None,
                    ty => self.qualified(&ty, Some(&Ty::Own(id, vec![])), name, callee.0),
                }
            }
            _ => Some(method),
        }
    }

    fn called(&self, callee: Id, first: Ty) -> Option<Ty> {
        if let Some(method) = self.callee(callee) {
            return Some(self.result(&method));
        }
        let facts = self.files[callee.0].facts;
        let row = &facts["exprs"][callee.1];
        let external = match text(&row[0]) {
            "P" => {
                let scope = (callee.0, number(&row[1]));
                match self.path(scope, text(&row[2]), Space::Values, 0) {
                    Some(Res::External(path)) => known::constructed(&path, vec![], first),
                    Some(Res::Variant(id, _)) => return Some(Ty::Own(id, vec![])),
                    Some(Res::Def(id)) if self.def(id)["k"] == "struct" => {
                        return Some(Ty::Own(id, vec![]))
                    }
                    Some(_) => None,
                    None => {
                        // A derived constructor has no declaration to find.
                        let (owner, name) = text(&row[2]).rsplit_once("::")?;
                        let owner = self.path(scope, owner, Space::Types, 0)?;
                        return self
                            .typed(owner, vec![])
                            .filter(|_| known::makes_self(name));
                    }
                }
            }
            "Q" => match self.ty((callee.0, number(&row[1]))) {
                Ty::Ext(kind, args) => {
                    known::constructed(&format!("std::{kind}::{}", text(&row[2])), args, first)
                }
                own => return known::makes_self(text(&row[2])).then_some(own),
            },
            _ => None,
        };
        external.or_else(|| match self.bounded(self.ty(callee)) {
            Ty::Fn(_, result) => Some(*result),
            _ => None,
        })
    }

    /// Replace a parameter that is bounded by `Fn(A) -> B` with that type.
    fn bounded(&self, ty: Ty) -> Ty {
        let ty = self.pointee(ty);
        match &ty {
            Ty::Param(..) => {
                let mut bounds = self.bounds(&ty).into_iter();
                bounds.find(|b| matches!(b, Ty::Fn(..))).unwrap_or(ty)
            }
            _ => ty,
        }
    }

    fn parameter(&self, method: &Method, position: usize, n: usize) -> Option<Ty> {
        let def = self.def(method.def);
        let row = number(def["a"].get(position)?);
        match self.bounded(self.ty((method.def.0, row))) {
            Ty::Fn(types, _) => Some(method.binding.apply(types.into_iter().nth(n)?)),
            _ => None,
        }
    }

    fn bounds(&self, ty: &Ty) -> Vec<Ty> {
        match ty {
            Ty::Param(scope, name) if name == "Self" => {
                let row = number(&self.scope(*scope)["trait"]);
                vec![Ty::Own((scope.0, row), vec![])]
            }
            Ty::Param(scope, name) => rows(&self.scope(*scope)["gen"])
                .filter(|g| g[0] == name.as_str())
                .flat_map(|g| rows(&g[1]))
                .map(|row| self.ty((scope.0, number(row))))
                .collect(),
            Ty::Bounds(types) => types.clone(),
            _ => vec![],
        }
    }

    // Members

    fn impl_type(&self, (file, row): Id) -> Ty {
        self.ty((file, number(&self.files[file].facts["impls"][row]["t"])))
    }

    fn impl_trait(&self, (file, row): Id) -> Ty {
        self.ty((file, number(&self.files[file].facts["impls"][row]["r"])))
    }

    /// Associated type of an impl, or of the bounds of a parameter.
    fn associated(&self, ty: &Ty, via: Option<&Ty>, name: &str) -> Option<Ty> {
        // An impl for a parameter does not count here, and no other is for one.
        if matches!(ty, Ty::Param(..)) {
            return None;
        }
        let list = self.associated.get(name)?;
        let heads = self.heads.as_ref().and_then(|h| h.associated.get(name));
        let places = heads.and_then(|h| h.matching(ty));
        let places = places.unwrap_or_else(|| (0..list.len()).collect());
        let mut found = Vec::new();
        for id in places.into_iter().map(|at| list[at]) {
            let item = &self.files[id.0].facts["impls"][id.1];
            let Some(row) = item["as"][name].as_u64() else {
                continue;
            };
            let mut binding = Binding::default();
            let own = self.impl_type(id);
            if matches!(own, Ty::Param(..)) || !binding.unify(&own, ty) {
                continue;
            }
            if via.is_some_and(|via| !Binding::default().unify(&self.impl_trait(id), via)) {
                continue;
            }
            let ty = binding.apply(self.ty((id.0, row as usize)));
            if !found.contains(&ty) {
                found.push(ty);
            }
        }
        unique(found.into_iter())
    }

    /// Method of a trait or of one of its supertraits.
    fn trait_function(&self, id: Id, name: &str, own: &Ty, depth: usize) -> Option<Method> {
        let def = self.def(id);
        if def["k"] != "trait" || depth > MAX_DEPTH {
            return None;
        }
        let mut functions = rows(&def["fns"]).map(|f| (id.0, number(f)));
        if let Some(def) = functions.find(|&f| self.def(f)["n"] == name) {
            let scope = (id.0, number(&self.def(id)["s"]));
            return Some(Method {
                def,
                binding: Binding(vec![(scope, "Self".into(), own.clone())]),
                foreign: false,
                general: false,
            });
        }
        let supers = rows(&def["sup"]).filter_map(|row| match self.ty((id.0, number(row))) {
            Ty::Own(id, _) => self.trait_function(id, name, own, depth + 1),
            _ => None,
        });
        let mut supers: Vec<_> = supers.collect();
        supers.dedup_by_key(|m| m.def);
        unique(supers.into_iter())
    }

    /// Traits that a scope declares or imports by name.
    fn own_traits(&self, scope: Id) -> Vec<Id> {
        let entry = self.scope(scope);
        let imported = rows(&entry["use"]).filter_map(|u| {
            match self.path(scope, text(&u[1]), Space::Types, 1)? {
                Res::Def(id) => Some(id),
                _ => None,
            }
        });
        let declared = rows(&entry["def"]).map(|d| (scope.0, number(d)));
        let all = declared.chain(imported);
        all.filter(|&id| self.def(id)["k"] == "trait").collect()
    }

    /// Functions of a name in the impls that can be for a type, in order.
    fn functions_for(&self, ty: &Ty, name: &str) -> Vec<(Id, Id)> {
        let all = self.functions.get(name).map_or(&[][..], Vec::as_slice);
        let heads = self.heads.as_ref().and_then(|h| h.functions.get(name));
        match heads.and_then(|h| h.matching(ty)) {
            Some(places) => places.into_iter().map(|at| all[at]).collect(),
            None => all.to_vec(),
        }
    }

    /// Impls of a trait that can be for a type, in order.
    fn impls_of(&self, id: Id, ty: &Ty) -> Vec<Id> {
        let Some(heads) = &self.heads else {
            let list = self.trait_impls.iter().copied();
            let of = |item: &Id| matches!(self.impl_trait(*item), Ty::Own(own, _) if own == id);
            return list.filter(of).collect();
        };
        let Some(own) = heads.traits.get(&id) else {
            return vec![];
        };
        match own.impls.matching(ty) {
            Some(places) => places.into_iter().map(|at| own.list[at]).collect(),
            None => own.list.clone(),
        }
    }

    /// Associated function of exactly this type that code in a file can name.
    /// An error means several match.
    fn function(&self, ty: &Ty, name: &str, from: usize) -> Result<Option<Method>, ()> {
        let one = |mut list: Vec<Method>| match list.len() {
            0 => Ok(None),
            1 => Ok(list.pop()),
            _ => Err(()),
        };
        if matches!(ty, Ty::Unknown) {
            return Ok(None);
        }
        if matches!(ty, Ty::Ext(kind, _) if known::inherent(kind, name)) {
            return Ok(None);
        }
        let (mut inherent, mut implemented, mut blanket) = (vec![], vec![], vec![]);
        for (id, def) in self.functions_for(ty, name) {
            let item = &self.files[id.0].facts["impls"][id.1];
            let own = self.impl_type(id);
            let mut binding = Binding::default();
            if !binding.unify(&own, ty) {
                continue;
            }
            let foreign = match self.impl_trait(id) {
                Ty::Own(id, _) if !self.traits[from].contains(&id) => continue,
                Ty::Own(..) => false,
                _ => item["r"] != 0,
            };
            let general = matches!(own, Ty::Param(..));
            if general && !self.satisfies(&own, ty) {
                continue;
            }
            let method = Method {
                def,
                binding,
                foreign,
                general,
            };
            if item["r"] == 0 {
                inherent.push(method);
            } else if general {
                blanket.push(method);
            } else {
                implemented.push(method);
            }
        }
        if !inherent.is_empty() {
            return one(inherent);
        }
        if let Ty::Own(id, _) = ty {
            if let Some(method) = self.trait_function(*id, name, ty, 0) {
                return Ok(Some(method));
            }
        }
        if matches!(ty, Ty::Param(..) | Ty::Bounds(_)) {
            let mut found = Vec::<Method>::new();
            for bound in self.bounds(ty) {
                if let Ty::Own(id, _) = bound {
                    if let Some(method) = self.trait_function(id, name, ty, 0) {
                        if found.iter().all(|m| m.def != method.def) {
                            found.push(method);
                        }
                    }
                }
            }
            if !found.is_empty() {
                return one(found);
            }
        }
        if !implemented.is_empty() {
            return one(implemented);
        }
        // Default methods of the traits that this type implements.
        for &(id, def) in self.declared.get(name).into_iter().flatten() {
            if self.def(def)["body"] != true || !self.traits[from].contains(&id) {
                continue;
            }
            let own = self.impls_of(id, ty).into_iter().filter_map(|item| {
                let own = self.impl_type(item);
                let applies = Binding::default().unify(&own, ty)
                    && (!matches!(own, Ty::Param(..)) || self.satisfies(&own, ty));
                applies.then_some(matches!(own, Ty::Param(..)))
            });
            if let Some(general) = own.min() {
                let scope = (id.0, number(&self.def(id)["s"]));
                let binding = Binding(vec![(scope, "Self".into(), ty.clone())]);
                let list = if general {
                    &mut blanket
                } else {
                    &mut implemented
                };
                list.push(Method {
                    def,
                    binding,
                    foreign: false,
                    general,
                });
            }
        }
        one(if implemented.is_empty() {
            blanket
        } else {
            implemented
        })
    }

    /// Whether a type can stand for the parameter of a blanket impl. Traits of
    /// other crates are assumed to be implemented.
    fn satisfies(&self, parameter: &Ty, ty: &Ty) -> bool {
        self.bounds(parameter).into_iter().all(|bound| match bound {
            Ty::Own(id, _) => self.implements(ty, id, 0),
            _ => true,
        })
    }

    fn implements(&self, ty: &Ty, id: Id, depth: usize) -> bool {
        let inherits = |bound: &Ty| {
            matches!(bound, Ty::Own(own, _) if *own == id || depth < MAX_DEPTH
            && rows(&self.def(*own)["sup"]).any(|row| {
                let parent = self.ty((own.0, number(row)));
                matches!(parent, Ty::Own(..)) && self.implements(&parent, id, depth + 1)
            }))
        };
        inherits(ty)
            || self.bounds(ty).iter().any(inherits)
            || self.impls_of(id, ty).into_iter().any(|item| {
                let own = self.impl_type(item);
                !matches!(own, Ty::Param(..)) && Binding::default().unify(&own, ty)
            })
    }

    fn qualified(&self, ty: &Ty, via: Option<&Ty>, name: &str, from: usize) -> Option<Method> {
        let Some(via) = via else {
            return self.function(ty, name, from).ok()?;
        };
        let matches = self
            .functions_for(ty, name)
            .into_iter()
            .filter_map(|(id, def)| {
                let mut binding = Binding::default();
                let own = self.impl_type(id);
                let found = !matches!(ty, Ty::Unknown | Ty::Param(..))
                    && binding.unify(&own, ty)
                    && Binding::default().unify(&self.impl_trait(id), via);
                found.then_some(Method {
                    def,
                    binding,
                    foreign: false,
                    general: false,
                })
            });
        let matches: Vec<_> = matches.collect();
        match (matches.is_empty(), via) {
            (false, _) => unique(matches.into_iter()),
            (true, Ty::Own(id, _)) => self.trait_function(*id, name, ty, 0),
            _ => None,
        }
    }

    /// Target of `*value` for smart pointers and `Deref` impls.
    fn deref(&self, ty: &Ty) -> Option<Ty> {
        match ty {
            Ty::Ext(name, args) if known::pointer(name) => args.first().cloned(),
            Ty::Own(..) => self.associated(ty, Some(&Ty::Ext("Deref".into(), vec![])), "Target"),
            _ => None,
        }
    }

    fn pointee(&self, mut ty: Ty) -> Ty {
        while let Ty::Ext(name, args) = &mut ty {
            if !known::pointer(name) || args.is_empty() {
                break;
            }
            ty = args.swap_remove(0);
        }
        ty
    }

    fn method(&self, receiver: &Ty, name: &str, from: usize) -> Option<Method> {
        let mut ty = receiver.clone();
        let mut general = None;
        for step in 0..8 {
            if let Some(method) = self.function(&ty, name, from).ok()? {
                let pointer = matches!(&ty, Ty::Ext(name, _) if known::pointer(name));
                if self.def(method.def)["self"] != true {
                    return None;
                }
                if !(method.general && pointer) {
                    // Box and friends implement most foreign traits themselves.
                    return (step == 0 || !method.foreign).then_some(method);
                }
                // The target of a pointer usually has the method that is meant.
                general.get_or_insert(method);
            }
            if let Ty::Ext(kind, args) = &ty {
                if known::method(kind, args, name, &Ty::Unknown, &Ty::Unknown).is_some() {
                    return None;
                }
            }
            match self.deref(&ty) {
                Some(target) => ty = target,
                None => break,
            }
        }
        general
    }

    /// View a project type that implements Iterator as one.
    fn iterated(&self, ty: Ty) -> Ty {
        let iterator = Ty::Ext("Iterator".into(), vec![]);
        match &ty {
            Ty::Own(..) => match self.associated(&ty, Some(&iterator), "Item") {
                Some(item) => Ty::Ext("Iterator".into(), vec![item]),
                None => ty,
            },
            Ty::Param(..) | Ty::Bounds(_) => {
                let mut bounds = self.bounds(&ty).into_iter();
                bounds.find(|b| matches!(b, Ty::Ext(..))).unwrap_or(ty)
            }
            _ => ty,
        }
    }

    fn returned(&self, receiver: &Ty, name: &str, args: (&Ty, &Ty), from: usize) -> Option<Ty> {
        if let Some(method) = self.method(receiver, name, from) {
            return Some(self.result(&method));
        }
        let (first, turbofish) = args;
        let mut ty = receiver.clone();
        for _ in 0..8 {
            // A project method that is ambiguous or not callable has no type.
            if self.function(&ty, name, from).ok()?.is_some() {
                return None;
            }
            ty = self.iterated(ty);
            match &ty {
                Ty::Ext(kind, args) => {
                    if let Some(result) = known::method(kind, args, name, first, turbofish) {
                        return Some(result);
                    }
                }
                Ty::Own(..) | Ty::Param(..) if matches!(name, "clone" | "to_owned") => {
                    return Some(ty)
                }
                _ => {}
            }
            ty = self.deref(&ty)?;
        }
        None
    }

    fn field(&self, owner: &Ty, name: &str) -> Option<Ty> {
        let mut ty = owner.clone();
        for _ in 0..8 {
            match &ty {
                Ty::Own(id, args) => {
                    if let Some(row) = self.def(*id)["f"][name].as_u64() {
                        let field = self.ty((id.0, row as usize));
                        return Some(self.arguments(*id, args).apply(field));
                    }
                }
                Ty::Tuple(types) => return types.get(name.parse::<usize>().ok()?).cloned(),
                _ => {}
            }
            ty = self.deref(&ty)?;
        }
        None
    }

    /// Type of a field that a pattern such as `Some(x)` or `Kind::A { x }` binds.
    fn payload(&self, value: Ty, scope: Id, path: &str, field: &str) -> Option<Ty> {
        let value = self.pointee(value);
        let res = self
            .path(scope, path, Space::Values, 0)
            .or_else(|| self.path(scope, path, Space::Types, 0))?;
        let (id, fields) = match res {
            Res::External(path) => {
                let Ty::Ext(kind, args) = value else {
                    return None;
                };
                return known::payload(&kind, args, path.rsplit("::").next()?);
            }
            Res::Variant(id, name) => (id, &self.def(id)["v"][name.as_str()]["f"]),
            res => match self.typed(res, vec![])? {
                Ty::Own(id, _) => (id, &self.def(id)["f"]),
                _ => return None,
            },
        };
        let args = match value {
            Ty::Own(own, args) if own == id => args,
            _ => vec![],
        };
        let field = self.ty((id.0, fields[field].as_u64()? as usize));
        Some(self.arguments(id, &args).apply(field))
    }

    fn element(&self, ty: Ty) -> Option<Ty> {
        let ty = self.iterated(self.pointee(ty));
        match ty {
            Ty::Ext(name, args) => known::element(&name, args),
            own => self.associated(&own, None, "Item"),
        }
    }

    // Sites

    fn node(&self, file: usize, line: &Value, name: &str) -> Option<&'a Value> {
        let key = (line[0].as_u64()?, line[1].as_u64()?, name);
        self.files[file].nodes.get(&key).copied()
    }

    fn definition(&self, id: Id) -> Option<&'a Value> {
        let def = self.def(id);
        let node = self.node(id.0, &def["l"], text(&def["n"]));
        node.filter(|_| !self.twins.contains(&id))
    }

    fn denoted(&self, res: Res) -> Option<&'a Value> {
        match res {
            Res::Def(id) | Res::Type(Ty::Own(id, _)) => self.definition(id),
            Res::Variant(id, _) if self.twins.contains(&id) => None,
            Res::Variant(id, name) => {
                self.node(id.0, &self.def(id)["v"][name.as_str()]["l"], &name)
            }
            _ => None,
        }
    }

    /// Declaration that a site names.
    fn target(&self, file: usize, row: usize) -> Option<&'a Value> {
        let facts = self.files[file].facts;
        let entry = &facts["exprs"][row];
        let scope = (file, number(&entry[1]));
        let path = |space| {
            let path = text(&entry[2]);
            // `Self::Item` has no node of its own, whatever type it stands for.
            self.path(scope, path, space, 0)
                .filter(|res| path == "Self" || !matches!(res, Res::Type(_)))
        };
        match text(&entry[0]) {
            "T" => self.denoted(path(Space::Types)?),
            "P" => self.denoted(path(Space::Values)?),
            "C" => {
                let callee = (file, number(&entry[1]));
                match self.invoked(callee, (file, number(&entry[2]))) {
                    Some(method) => self.definition(method.def),
                    // A constructor, or a trait function of an unknown type.
                    None if self.callee(callee).is_none() => self.target(file, callee.1),
                    None => None,
                }
            }
            // An import can bind a type and a value of one name.
            "U" => {
                let found =
                    [Space::Types, Space::Values].map(|s| path(s).and_then(|r| self.denoted(r)));
                match found {
                    [Some(a), Some(b)] if a["id"] != b["id"] => None,
                    [a, b] => a.or(b),
                }
            }
            "Q" => self.definition(self.callee((file, row))?.def),
            "M" => {
                let (row, name) = (number(&entry[1]), text(&entry[2]));
                // References are transparent. If a trait is also implemented for
                // `&T`, a pattern or closure parameter can mean either method. For
                // `&mut T` this also depends on how the method takes `self`.
                let op = text(&facts["exprs"][row][0]);
                let declared = !matches!(op, "A" | "B" | "E" | "V" | "#");
                let method = self.method(&self.receiver((file, row)), name, file)?;
                let place = &facts["exprs"][row];
                let written = ["T", "X", "+"].contains(&text(&place[0]));
                let exclusive = rows(place).last().is_some_and(|mark| mark == true);
                let direct = self.def(method.def)["mut"] == true || written && !exclusive;
                let unclear = |marks: [bool; 2]| marks[1] && !direct || marks[0] && !declared;
                let traits = self.declared.get(name).into_iter().flatten();
                let of = |id: &Id| self.heads.as_ref()?.traits.get(id);
                let mut traits = traits.filter_map(|(id, _)| of(id));
                if unclear(self.marks.get(name).copied().unwrap_or_default())
                    || traits.any(|own| unclear(own.marks))
                {
                    return None;
                }
                self.definition(method.def)
            }
            _ => None,
        }
    }

    pub(super) fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let file = *self.paths.get(path)?;
        if self.file.replace(file) != file {
            self.types.take();
            self.names.take();
        }
        let node = self.target(file, site["rust"].as_u64()? as usize);
        self.pass();
        let node = node?;
        let kind = node["kind"].as_str()?;
        let name = site["referenceName"].as_str()?;
        let fits = match site["referenceKind"].as_str()? {
            "function_ref" => matches!(kind, "function" | "method"),
            "calls" => kind != "variable",
            _ => true,
        };
        if !fits {
            return None;
        }
        if site["referenceKind"] == "imports" {
            return Some(Hit::imported(node));
        }
        if site["referenceKind"] == "function_ref" {
            return Some(Hit {
                node,
                strategy: "function-ref",
                confidence: 0.95,
            });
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
        // Scope and imports select the target. Ranking supplies the reference
        // resolver's metadata when it agrees.
        Some(match ranked(names, files, path, "rust", site, name) {
            Some((best, confidence)) if best["id"] == node["id"] => Hit {
                node,
                strategy: "exact-match",
                confidence,
            },
            _ if node["filePath"] != path => Hit::imported(node),
            _ => Hit {
                node,
                strategy: "exact-match",
                confidence: 0.9,
            },
        })
    }
}

impl Binding {
    /// Match an impl type against a concrete one. Unknown parts always match.
    fn unify(&mut self, own: &Ty, ty: &Ty) -> bool {
        let all = |binding: &mut Self, own: &[Ty], ty: &[Ty]| {
            own.iter().zip(ty).all(|(own, ty)| binding.unify(own, ty))
        };
        match (own, ty) {
            (Ty::Param(scope, name), _) => {
                self.0.push((*scope, name.clone(), ty.clone()));
                true
            }
            (Ty::Unknown, _) => false,
            (_, Ty::Unknown | Ty::Param(..)) => !self.0.is_empty() || matches!(ty, Ty::Unknown),
            (Ty::Own(a, own), Ty::Own(b, ty)) => a == b && all(self, own, ty),
            (Ty::Ext(a, own), Ty::Ext(b, ty)) => a == b && all(self, own, ty),
            (Ty::Tuple(own), Ty::Tuple(ty)) => own.len() == ty.len() && all(self, own, ty),
            _ => own == ty,
        }
    }

    /// Parameters of a callee mean nothing to its caller unless they are bound.
    fn apply(&self, ty: Ty) -> Ty {
        let all = |types: Vec<Ty>| types.into_iter().map(|t| self.apply(t)).collect();
        match ty {
            Ty::Param(scope, name) => {
                let mut bound = self.0.iter().filter(|(s, n, _)| *s == scope && *n == name);
                bound.next().map_or(Ty::Unknown, |(_, _, ty)| ty.clone())
            }
            Ty::Own(id, args) => Ty::Own(id, all(args)),
            Ty::Ext(name, args) => Ty::Ext(name, all(args)),
            Ty::Tuple(types) => Ty::Tuple(all(types)),
            Ty::Fn(types, result) => Ty::Fn(all(types), Box::new(self.apply(*result))),
            Ty::Bounds(types) => Ty::Bounds(all(types)),
            Ty::Unknown => ty,
        }
    }
}

#[cfg(test)]
mod tests;
