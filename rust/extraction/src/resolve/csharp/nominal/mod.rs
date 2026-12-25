// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types, members and calls for languages with nominal classes: C#, VB.NET, Dart and
//! Swift.
//!
//! `build` stores declarations and typed expressions of each file. `Index` joins the
//! files and evaluates those rows on demand. What a name can see differs by language
//! and is left to `Rules`. The standard library is a stub written in the language
//! itself: it gives types to expressions, but it has no graph nodes, so nothing links
//! to it. Whatever stays open is unresolved: unknown receivers, external names and
//! overloads that the known argument types do not separate.

use super::super::{nodes, ranked, Files, Hit, Names, Resolver};
use crate::{parallel, value::Value};
use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

pub(in crate::resolve) mod build;
pub(in crate::resolve) mod face;
use build::{NAMED, OPTIONAL, RECEIVER, VARIADIC};

/// Limits nested evaluation, which uses the stack.
const MAX_NESTING: usize = 40;
/// Limits function types in function types.
const MAX_FUNCTIONS: usize = 8;
/// Number types. Later ones hold the values of earlier ones.
const WIDER: [&str; 10] = [
    "Byte", "Char", "Int16", "UInt16", "Int32", "UInt32", "Int64", "UInt64", "Single", "Double",
];
/// Depth of members that override one of an unknown type.
const OUTSIDE: usize = 1000;
/// Infer from all arguments.
const ALL: (Option<usize>, usize) = (None, usize::MAX);
/// Steps of one evaluation before it settles for incomplete results.
const MAX_STEPS: usize = 2000;
/// Any number of type arguments.
pub(in crate::resolve) const ANY: usize = usize::MAX;

/// (file, row) in `file["nominal"]["defs"]`. File zero is the stub.
pub(in crate::resolve) type Id = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
pub(in crate::resolve) enum Ty {
    Unknown,
    Null,
    /// Type of the project or the stub, with its arguments.
    Own(usize, Vec<Ty>),
    /// A type that is declared nowhere.
    Ext(String),
    /// Generic parameter that a call has yet to bind, and that accepts any type.
    Open,
    /// Generic parameter of a declaration.
    Param(Id, String),
    Tuple(Vec<Ty>, Vec<String>),
    Fn(Vec<Ty>, Box<Ty>),
}

/// Values of generic parameters.
pub(in crate::resolve) type Binding = Vec<(Id, String, Ty)>;

/// A declaration, seen through the type that owns or inherits it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::resolve) struct Cand {
    pub def: Id,
    pub bind: Binding,
    /// Distance from the receiver's type.
    pub depth: usize,
    /// An extension member, whose first parameter or extended type is the receiver.
    pub extends: bool,
}

/// What a row denotes.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::resolve) enum Val {
    None,
    Inst(Ty),
    Type(Ty),
    /// Namespace, or import prefix.
    Space(String),
    /// Members or functions with one name.
    Group(Vec<Cand>),
    /// `base` or `super` in this type.
    Super(usize),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Fit {
    No,
    Maybe,
    /// Converts.
    Yes,
    Same,
}

/// A candidate of a call with what its parameters accept.
struct Rated<'c> {
    cand: &'c Cand,
    /// Parameter type of each argument as declared, and with inferred arguments.
    written: Vec<Ty>,
    types: Vec<Ty>,
    rates: Vec<Fit>,
}

/// Nodes by line, column and name.
type Placed<'a> = HashMap<(u64, u64, &'a str), &'a Value>;

pub(in crate::resolve) struct File<'a> {
    pub path: &'a str,
    pub facts: &'a Value,
    content: &'a Value,
    /// See `File::nodes`.
    nodes: OnceLock<Placed<'a>>,
}

impl<'a> File<'a> {
    /// Few files are asked for theirs after an edit.
    fn nodes(&self) -> &Placed<'a> {
        self.nodes.get_or_init(|| {
            nodes(self.content)
                .filter(|n| n["kind"] != "import" && n["kind"] != "file")
                // The parsed declaration, not the node that a framework adds to it.
                .filter(|n| !crate::resolve::server::twin(n))
                .filter_map(|n| {
                    let line = n["startLine"].as_u64()?;
                    Some(((line, n["startColumn"].as_u64()?, n["name"].as_str()?), n))
                })
                .collect()
        })
    }
}

pub(in crate::resolve) struct Type<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub parts: Vec<Id>,
    pub generics: Vec<&'a str>,
    pub members: HashMap<&'a str, Vec<Id>>,
    /// Declared elsewhere, only extended here.
    pub opaque: bool,
}

/// How a language finds names.
pub(in crate::resolve) trait Rules<'a>: Send + Sync {
    /// A name in the scope of a declaration. With `types`, only types and namespaces.
    fn name(
        &self,
        index: &Index<'a>,
        file: usize,
        def: Option<usize>,
        name: &str,
        arity: usize,
        types: bool,
    ) -> Val;
    fn in_space(
        &self,
        index: &Index<'a>,
        file: usize,
        space: &str,
        name: &str,
        arity: usize,
    ) -> Val;
    /// Extension members with this name that the declaration can see.
    fn extensions(&self, index: &Index<'a>, at: Id, name: &str) -> Vec<Id>;
    /// Methods may share a name.
    fn overloads(&self) -> bool {
        true
    }
    /// Argument labels select the function, as in Swift.
    fn labels(&self) -> bool {
        false
    }
    /// VB.NET: facts have names in lower case, a function is called without parentheses,
    /// and a value is indexed with them.
    fn basic(&self) -> bool {
        false
    }
    /// Whether code in a file can use a declaration that is found by its type.
    fn visible(&self, _index: &Index<'a>, _file: usize, _def: Id) -> bool {
        true
    }
}

/// What the project declares.
pub(in crate::resolve) struct Tables<'a> {
    pub files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    pub types: Vec<Type<'a>>,
    type_of: HashMap<Id, usize>,
    /// Declarations of each namespace.
    pub spaces: HashMap<String, Vec<Id>>,
    /// Types of the stub.
    known: HashMap<&'a str, Vec<usize>>,
    /// Names of members in the project that are no extensions.
    declared: HashSet<&'a str>,
    rules: Option<Box<dyn Rules<'a> + 'a>>,
    /// Direct base types with the type's own parameters.
    supers: Vec<Vec<Ty>>,
}

/// What one thread found out.
#[derive(Default)]
pub(in crate::resolve) struct State {
    /// Values that met no cycle and no limit, with how much deeper their search went.
    values: RefCell<HashMap<Id, (Val, usize)>>,
    /// The others, until the file is done.
    own: RefCell<HashMap<Id, Val>>,
    file: Cell<Option<usize>>,
    /// Results of the current evaluation that a cycle has cut short. They are only
    /// used once it takes many steps.
    drafts: RefCell<HashMap<Id, Val>>,
    /// How many of them there were.
    steps: Cell<usize>,
    active: RefCell<HashSet<Id>>,
    /// Counts evaluations that were cut short. Their results are not kept.
    cuts: Cell<usize>,
    nesting: Cell<usize>,
    /// The deepest nesting that was asked for.
    deepest: Cell<usize>,
    /// The start of the row that is evaluated. `eval` finds it first, without nesting.
    head: Cell<Option<Id>>,
    /// Fields whose type is being read, each with the nesting it was asked at.
    reading: RefCell<Vec<(Id, usize)>>,
    /// Base lists are being read, so inherited names do not count.
    bare: Cell<bool>,
    /// For Dart: libraries whose exports a library can see, itself included.
    pub seen: RefCell<HashMap<usize, Rc<HashSet<usize>>>>,
}

/// A result depends only on the files and on what was asked before in the same file.
pub(in crate::resolve) type Index<'a> = Resolver<Tables<'a>, State>;

impl State {
    /// A known value and how much deeper its search went, unless the limit would have
    /// cut that short here. `None` in place of the depth if it holds only in this file.
    fn known(&self, id: Id, nesting: usize) -> Option<(Val, Option<usize>)> {
        if let Some((value, more)) = self.values.borrow().get(&id) {
            return (nesting + more < MAX_NESTING).then(|| (value.clone(), Some(*more)));
        }
        let own = self.own.borrow();
        own.get(&id).map(|value| (value.clone(), None))
    }

    fn deepen(&self, nesting: usize) {
        self.deepest.set(self.deepest.get().max(nesting));
    }

    fn cut(&self) {
        self.cuts.set(self.cuts.get() + 1);
    }
}

/// The row that a call, member or index starts with, or zero.
fn head(row: &Value) -> usize {
    match text(&row[0]) {
        "C" | "M" | "I" | "V" => number(&row[1]),
        _ => 0,
    }
}

pub(in crate::resolve) fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub(in crate::resolve) fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

pub(in crate::resolve) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

pub(in crate::resolve) fn is_type(kind: &str) -> bool {
    matches!(
        kind,
        "class" | "struct" | "interface" | "enum" | "delegate" | "alias" | "ext"
    )
}

/// Directories that two paths share from the root.
pub(in crate::resolve) fn shared(a: &str, b: &str) -> usize {
    let folders = |p: &'_ str| p.rsplit_once('/').map_or(String::new(), |(d, _)| d.into());
    let (a, b): (String, String) = (folders(a), folders(b));
    let same = a.split('/').zip(b.split('/')).take_while(|(a, b)| a == b);
    same.filter(|(a, _)| !a.is_empty()).count()
}

impl<'a> Index<'a> {
    /// `merge` groups the parts of one type. Types without a group stand alone.
    pub fn new(
        files: &'a Files,
        language: &str,
        stub: &'a Value,
        merge: impl Fn(&Index<'a>, Id) -> Option<String>,
    ) -> Self {
        let mut index = Self::over(Arc::new(Tables {
            files: vec![File {
                path: "",
                facts: &stub["nominal"],
                content: &Value::Null,
                nodes: OnceLock::new(),
            }],
            paths: HashMap::new(),
            types: Vec::new(),
            type_of: HashMap::new(),
            spaces: HashMap::new(),
            known: HashMap::new(),
            declared: HashSet::new(),
            rules: None,
            supers: Vec::new(),
        }));
        for (path, file) in files {
            let facts = &file["nominal"];
            if !facts.is_object() || nodes(file).next().is_none_or(|n| n["language"] != language) {
                continue;
            }
            let next = index.files.len();
            index.paths.insert(path, next);
            index.files.push(File {
                path,
                facts,
                content: file,
                nodes: OnceLock::new(),
            });
        }
        let mut groups = HashMap::new();
        for file in 0..index.files.len() {
            for (row, def) in rows(&index.files[file].facts["defs"]).enumerate() {
                if !is_type(text(&def["k"])) {
                    continue;
                }
                let id = (file, row);
                let key = merge(&index, id).filter(|_| file != 0);
                let known = key.as_ref().and_then(|k| groups.get(k)).copied();
                let number = known.unwrap_or(index.types.len());
                if let Some(ty) = index.types.get_mut(number) {
                    ty.parts.push(id);
                } else {
                    index.types.push(Type {
                        name: text(&def["n"]),
                        kind: text(&def["k"]),
                        parts: vec![id],
                        generics: rows(&def["g"]).map(|g| text(&g[0])).collect(),
                        members: HashMap::new(),
                        opaque: false,
                    });
                    if file == 0 {
                        let list = index.known.entry(text(&def["n"])).or_default();
                        list.push(number);
                        if let Some(other) = def["i"].as_str() {
                            index.known.entry(other).or_default().push(number);
                        }
                    }
                }
                index.type_of.insert(id, number);
                groups.extend(key.map(|key| (key, number)));
            }
        }
        let tables = &*index.tables;
        let all: Vec<_> = (0..tables.files.len()).collect();
        let found = parallel::map(&all, |file| {
            let defs = rows(&tables.files[*file].facts["defs"]).enumerate();
            let found = defs.filter_map(|(row, def)| {
                let owner = (*file, def["p"].as_u64()? as usize);
                let ty = *tables.type_of.get(&owner)?;
                let name = match text(&def["k"]) {
                    "ctor" => "init",
                    "init" => "",
                    _ => text(&def["n"]),
                };
                let own = *file != 0 && tables.types[ty].kind != "ext" && !has_receiver(def);
                Some((ty, name, row, own))
            });
            found.collect::<Vec<_>>()
        });
        let mut members: Vec<Vec<(&str, Id)>> = vec![Vec::new(); index.types.len()];
        for (file, found) in found.into_iter().enumerate() {
            for (ty, name, row, own) in found {
                if own {
                    index.declared.insert(name);
                }
                members[ty].push((name, (file, row)));
            }
        }
        let members = parallel::map_owned(members, |_, list| {
            let mut own: HashMap<_, Vec<_>> = HashMap::new();
            for (name, id) in list {
                own.entry(name).or_default().push(id);
            }
            own
        });
        for (ty, members) in index.types.iter_mut().zip(members) {
            ty.members = members;
        }
        index
    }

    pub fn with(mut self, rules: impl Rules<'a> + 'a) -> Self {
        self.rules = Some(Box::new(rules));
        // Later lookups go through supertypes, so read them all first.
        let new = || {
            let index = Self::over(self.tables.clone());
            index.state.bare.set(true);
            index
        };
        let all: Vec<_> = (0..self.types.len()).collect();
        let supers = parallel::map_with(&all, new, |index, ty| {
            let mut found = Vec::new();
            for &(file, part) in &index.types[*ty].parts {
                for base in rows(&index.def((file, part))["b"]) {
                    found.push(index.ty(file, number(base)));
                }
            }
            found
        });
        self.supers = supers;
        self
    }

    /// Give the members of an extension to the type that it extends.
    pub fn extend(&mut self, extension: usize, target: usize) {
        let parts = std::mem::take(&mut self.types[extension].parts);
        let members = std::mem::take(&mut self.types[extension].members);
        for part in &parts {
            self.type_of.insert(*part, target);
        }
        self.types[target].parts.extend(parts);
        for (name, defs) in members {
            let own = self.types[target].members.entry(name).or_default();
            own.extend(defs);
        }
    }

    /// Whether base lists are being read, so that inherited names do not count.
    pub fn bare(&self) -> bool {
        self.state.bare.get()
    }

    /// Members that the type itself declares.
    pub fn own(&self, ty: usize, name: &str) -> Vec<Cand> {
        let found = self.types[ty].members.get(name).into_iter().flatten();
        let cand = |&def| Cand {
            def,
            bind: vec![],
            depth: 0,
            extends: false,
        };
        found.map(cand).collect()
    }

    fn rules(&self) -> &(dyn Rules<'a> + 'a) {
        self.rules.as_deref().expect("rules are set after indexing")
    }

    pub fn def(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["defs"][row]
    }

    pub fn owner(&self, id: Id) -> Option<Id> {
        self.def(id)["p"].as_u64().map(|p| (id.0, p as usize))
    }

    /// The declaration and everything around it, innermost first.
    pub fn around(
        &self,
        file: usize,
        def: Option<usize>,
    ) -> impl Iterator<Item = Id> + use<'_, 'a> {
        std::iter::successors(def.map(|d| (file, d)), |id| self.owner(*id))
    }

    pub fn type_at(&self, id: Id) -> Option<usize> {
        self.type_of.get(&id).copied()
    }

    /// A type of the standard library.
    pub fn standard(&self, name: &str, arity: usize) -> Option<usize> {
        let found = self.known.get(name)?;
        let fits = |t: &&usize| arity == ANY || self.types[**t].generics.len() == arity;
        found.iter().find(fits).copied()
    }

    /// The type itself, with its own parameters as arguments.
    pub fn itself(&self, ty: usize) -> Ty {
        let info = &self.types[ty];
        let first = info.parts[0];
        let own = |name: &&str| Ty::Param(first, (*name).to_owned());
        Ty::Own(ty, info.generics.iter().map(own).collect())
    }

    /// The graph node of a declaration.
    pub fn node(&self, id: Id) -> Option<&'a Value> {
        let def = self.def(id);
        let (line, column) = (def["l"][0].as_u64()?, def["l"][1].as_u64()?);
        let name = spelling(def);
        let nodes = self.files[id.0].nodes();
        let found = nodes.get(&(line, column, name));
        // A setter in Dart has the name of its getter.
        let setter = || nodes.get(&(line, column, name.strip_suffix('=')?));
        found.or_else(setter).copied()
    }

    /// The part of a type to link to: in the same file, in the file that is named after
    /// the type, or the nearest one.
    fn part(&self, file: usize, ty: usize) -> Option<Id> {
        let info = &self.types[ty];
        let path = self.files[file].path;
        let named = |id: &Id| {
            let name = self.files[id.0].path.rsplit('/').next().unwrap_or_default();
            let mut parts = name.split('.');
            (
                parts.next() == Some(spelling(self.def(*id))),
                parts.count() == 1,
            )
        };
        if info.kind == "alias" && info.parts.len() > 1 {
            return None; // Variants under `#if`.
        }
        info.parts
            .iter()
            .filter(|p| !self.def(**p)["e"].is_u64() && self.node(**p).is_some())
            .min_by_key(|p| {
                let near = shared(path, self.files[p.0].path);
                (p.0 != file, Reverse(named(p)), Reverse(near), **p)
            })
            .copied()
    }

    // Types

    fn row(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["rows"][row]
    }

    /// The type of a row, whether it is a type or a value.
    pub fn ty(&self, file: usize, row: usize) -> Ty {
        let value = self.eval((file, row));
        self.of(value)
    }

    fn of(&self, value: Val) -> Ty {
        match value {
            Val::Inst(ty) | Val::Type(ty) => ty,
            Val::Group(list) => self
                .plain(&list)
                .map_or(Ty::Unknown, |c| self.of(self.read(c))),
            Val::Super(ty) => self.supers[ty].first().cloned().unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        }
    }

    /// What a name means without a call. Swift variables can share it with functions.
    fn plain<'c>(&self, list: &'c [Cand]) -> Option<&'c Cand> {
        if let [only] = list {
            return Some(only);
        }
        let mut fields = list.iter().filter(|c| self.def(c.def)["k"] == "field");
        let first = fields.next().filter(|_| self.rules().labels());
        first.filter(|_| fields.next().is_none())
    }

    /// The value of one declaration when it is not called.
    fn read(&self, cand: &Cand) -> Val {
        let def = self.def(cand.def);
        match text(&def["k"]) {
            "field" | "case" => {
                // `var a = b` and `var b = a` stand for each other without any
                // evaluation in between that could notice it.
                let asked = (cand.def, self.state.nesting.get());
                if self.state.reading.borrow().contains(&asked) {
                    return Val::None;
                }
                self.state.reading.borrow_mut().push(asked);
                let ty = self.ty(cand.def.0, number(&def["t"]));
                self.state.reading.borrow_mut().pop();
                Val::Inst(apply(ty, &cand.bind))
            }
            kind if is_type(kind) => match self.type_at(cand.def) {
                Some(ty) => Val::Type(self.alias(Ty::Own(ty, vec![]))),
                None => Val::None,
            },
            _ => {
                let skip = usize::from(cand.extends && has_receiver(def));
                let parameters = rows(&def["a"]).skip(skip);
                let types = parameters.map(|p| self.ty(cand.def.0, number(&p[1])));
                let types = types.map(|t| apply(t, &cand.bind)).collect();
                let result = self.ty(cand.def.0, number(&def["r"]));
                Val::Inst(Ty::Fn(types, Box::new(apply(result, &cand.bind))))
            }
        }
    }

    /// Follow a type alias.
    fn alias(&self, ty: Ty) -> Ty {
        let Ty::Own(number_, args) = &ty else {
            return ty;
        };
        let info = &self.types[*number_];
        if info.kind != "alias" || info.opaque {
            return ty;
        }
        let id = info.parts[0];
        let target = self.ty(id.0, number(&self.def(id)["t"]));
        apply(target, &self.bind(*number_, args))
    }

    fn bind(&self, ty: usize, args: &[Ty]) -> Binding {
        let info = &self.types[ty];
        let Some(&first) = info.parts.first() else {
            return vec![];
        };
        let value = |i: usize| args.get(i).cloned().unwrap_or(Ty::Unknown);
        let names = info.generics.iter().enumerate();
        names
            .map(|(i, name)| (first, (*name).to_owned(), value(i)))
            .collect()
    }

    /// A type and its supertypes, nearest first, with their distance. The flag tells
    /// that some of them are not known.
    pub fn line(&self, ty: &Ty) -> (Vec<(Ty, usize)>, bool) {
        let (mut found, mut open) = (vec![(ty.clone(), 0)], false);
        let mut seen = HashSet::new();
        let mut at = 0;
        // Without overloads, all inherited code comes before the interfaces.
        let mut late = Vec::new();
        loop {
            if at == found.len() {
                found.append(&mut late);
            }
            let Some((ty, depth)) = found.get(at).cloned() else {
                break;
            };
            at += 1;
            match &ty {
                Ty::Own(number, args) => {
                    if !seen.insert(*number) || seen.len() > 200 {
                        continue;
                    }
                    open |= self.types[*number].opaque;
                    let bind = self.bind(*number, args);
                    let bases = self.supers.get(*number).into_iter().flatten();
                    let bases = bases.map(|b| (apply(b.clone(), &bind), depth + 1));
                    if self.rules().overloads() {
                        found.extend(bases);
                    } else {
                        let first = self.types[*number].parts.first();
                        let chain = first.map_or(0, |p| self::number(&self.def(*p)["c"]));
                        let mut bases: Vec<_> = bases.collect();
                        late.extend(bases.split_off(chain.min(bases.len())));
                        found.splice(at..at, bases);
                    }
                }
                Ty::Param(id, name) => {
                    let bounds = self.bounds(*id, name);
                    if depth < 8 {
                        found.extend(bounds.into_iter().map(|b| (b, depth + 1)));
                    }
                }
                Ty::Ext(_) | Ty::Unknown => open = true,
                _ => {}
            }
        }
        (found, open)
    }

    fn bounds(&self, id: Id, name: &str) -> Vec<Ty> {
        let mut parts = vec![id];
        if let Some(ty) = self.type_at(id) {
            parts.clone_from(&self.types[ty].parts);
        }
        let mut found = Vec::new();
        for id in parts {
            for own in rows(&self.def(id)["g"]).filter(|g| g[0] == name) {
                found.extend(rows(&own[1]).map(|b| self.ty(id.0, number(b))));
            }
        }
        found
    }

    /// Arguments of the first supertype with one of these names in the stub.
    fn arguments(&self, ty: &Ty, names: &[&str]) -> Option<Vec<Ty>> {
        let wanted: Vec<_> = names
            .iter()
            .filter_map(|name| self.known.get(name))
            .flatten()
            .collect();
        self.line(ty).0.into_iter().find_map(|(ty, _)| match ty {
            Ty::Own(number, args) if wanted.contains(&&number) => Some(args),
            _ => None,
        })
    }

    /// Parameters and result of a function type or a delegate.
    pub fn function(&self, ty: &Ty) -> Option<(Vec<Ty>, Ty)> {
        match ty {
            Ty::Fn(types, result) => Some((types.clone(), (**result).clone())),
            _ if self.present(ty).is_some() => self.function(self.present(ty)?),
            Ty::Own(number_, args) => {
                let info = &self.types[*number_];
                let id = *info.parts.first()?;
                let bind = self.bind(*number_, args);
                if info.kind != "delegate" {
                    return (info.name == "Expression").then(|| self.function(args.first()?))?;
                }
                let def = self.def(id);
                let types = rows(&def["a"]).map(|p| self.ty(id.0, number(&p[1])));
                let types = types.map(|t| apply(t, &bind)).collect();
                Some((types, apply(self.ty(id.0, number(&def["r"])), &bind)))
            }
            _ => None,
        }
    }

    // Names

    /// Members of a type by name. Hidden and overridden ones are left out. The flag
    /// tells that an unknown supertype may have more.
    pub fn members(&self, ty: &Ty, name: &str, skip_own: bool) -> (Vec<Cand>, bool) {
        let (line, open) = self.line(ty);
        let mut found: Vec<Cand> = Vec::new();
        let mut placed = Vec::new();
        let own = ty;
        let general = match ty {
            Ty::Own(n, _) => self.types[*n].kind == "interface",
            _ => true,
        };
        for (ty, depth) in line {
            let Ty::Own(number, args) = &ty else {
                continue;
            };
            if skip_own && depth == 0 {
                continue;
            }
            let Some(defs) = self.types[*number].members.get(name) else {
                continue;
            };
            let method = |id: &Id| self.def(*id)["k"] == "method";
            // A field or type hides what is further away, and methods hide a field.
            let hidden = found.iter().any(|c| c.depth < depth)
                || !found.is_empty() && !defs.iter().all(method);
            if !found.is_empty() && !self.rules().overloads() {
                break;
            }
            if hidden && !(self.rules().overloads() && defs.iter().all(method)) {
                continue;
            }
            if hidden && !found.iter().all(|c| method(&c.def)) {
                break;
            }
            let bind = self.bind(*number, args);
            for &def in defs {
                if self
                    .only_for(def)
                    .is_some_and(|only| !general && only != *own)
                {
                    continue;
                }
                let same = |c: &&mut Cand| {
                    let of = |id| self.owner(id).and_then(|o| self.type_at(o));
                    let arity = |id| rows(&self.def(id)["g"]).count();
                    let abstract_ = |id| self.def(id)["q"] == true;
                    (of(c.def) != of(def) || abstract_(c.def) || abstract_(def))
                        && arity(c.def) == arity(def)
                        && self.same_shape((c.def, &c.bind), (def, &bind))
                };
                if let Some(over) = found.iter_mut().find(same) {
                    // An override takes part at the level of its base.
                    if self.def(over.def)["o"] == true {
                        over.depth = depth;
                        placed.push(over.def);
                    }
                    // A known type has the method of an extension instead of the
                    // requirement that it meets.
                    if self.def(over.def)["q"] == true && self.def(def)["q"] != true && !general {
                        over.def = def;
                        over.bind.clone_from(&bind);
                    }
                    continue;
                }
                found.push(Cand {
                    def,
                    bind: bind.clone(),
                    depth,
                    extends: false,
                });
            }
        }
        // The base of the others is outside.
        for cand in &mut found {
            if self.def(cand.def)["o"] == true && !placed.contains(&cand.def) {
                cand.depth += OUTSIDE;
            }
        }
        (found, open)
    }

    /// The type in `extension P where Self == T`.
    fn only_for(&self, def: Id) -> Option<Ty> {
        let owner = self.owner(def)?;
        let row = number(self.def(owner).get("w")?);
        Some(self.ty(owner.0, row)).filter(|t| *t != Ty::Unknown)
    }

    /// Whether two methods have equal parameters, as far as they are written.
    fn same_shape(&self, a: (Id, &Binding), b: (Id, &Binding)) -> bool {
        let shape = |(id, bind): (Id, &Binding)| -> Vec<(Ty, &'a str)> {
            let own = rows(&self.def(id)["a"]);
            own.map(|p| (apply(self.ty(id.0, number(&p[1])), bind), text(&p[3])))
                .collect()
        };
        let (x, y) = (shape(a), shape(b));
        x.len() == y.len()
            && x.iter().zip(&y).all(|(x, y)| {
                x.1 == y.1
                    && match (&x.0, &y.0) {
                        (Ty::Own(a, _), Ty::Own(b, _)) => a == b,
                        (Ty::Param(..), Ty::Param(..)) | (Ty::Unknown, _) | (_, Ty::Unknown) => {
                            true
                        }
                        (a, b) => a == b,
                    }
            })
    }

    /// A list of candidates as a value. Types are not candidates.
    pub fn group(&self, found: Vec<Cand>, arity: usize) -> Val {
        let types: Vec<_> = found
            .iter()
            .filter_map(|c| self.type_at(c.def))
            .filter(|t| arity == ANY || self.types[*t].generics.len() == arity)
            .collect();
        match types.first() {
            Some(&ty) if types.iter().all(|t| *t == ty) => Val::Type(Ty::Own(ty, vec![])),
            _ if found.iter().all(|c| self.type_at(c.def).is_some()) => Val::None,
            _ => Val::Group(found),
        }
    }

    fn member(&self, owner: Val, name: &str, arity: usize, at: Id) -> Val {
        let fixed = matches!(owner, Val::Type(_));
        let (ty, up) = match owner {
            Val::Space(space) => return self.rules().in_space(self, at.0, &space, name, arity),
            Val::Super(ty) => (self.itself(ty), true),
            Val::Type(ty) => (self.alias(ty), false),
            other => (self.of(other), false),
        };
        if let (Some(args), true) = (self.stands(&ty, "Metatype"), self.rules().labels()) {
            let ty = args.first().cloned().unwrap_or(Ty::Unknown);
            return self.member(Val::Type(ty), name, arity, at);
        }
        if let Ty::Tuple(types, names) = &ty {
            let by_name = names.iter().position(|n| n == name);
            let digits = name.trim_start_matches(|c: char| !c.is_ascii_digit());
            let first = usize::from(digits.len() != name.len());
            let by_number = || digits.parse::<usize>().ok()?.checked_sub(first);
            let found = by_name.or_else(by_number).and_then(|i| types.get(i));
            return found.map_or(Val::None, |t| Val::Inst(t.clone()));
        }
        let (mut found, open) = self.members(&ty, name, up);
        found.retain(|c| self.rules().visible(self, at.0, c.def));
        if up && open && !self.rules().overloads() {
            return Val::None; // An unknown superclass may have it.
        }
        if !found.is_empty() {
            return self.group(found, arity);
        }
        if let Some(inner) = self.present(&ty).filter(|_| self.rules().labels()) {
            // Not every way to unwrap a value is known.
            let inner = inner.clone();
            let owner = if fixed {
                Val::Type(inner)
            } else {
                Val::Inst(inner)
            };
            return self.member(owner, name, arity, at);
        }
        if name == "Invoke" && self.function(&ty).is_some() {
            return Val::Inst(ty);
        }
        if ty != Ty::Unknown {
            // Every type has the members of `Object`.
            let object = self.standard("Object", 0).map(|n| Ty::Own(n, vec![]));
            let found = object.map_or(vec![], |o| self.members(&o, name, false).0);
            if !found.is_empty() {
                return self.group(found, arity);
            }
        }
        if let (true, Ty::Own(n, _)) = (fixed, &ty) {
            if self.foreign(&ty) && self.types[*n].kind == "enum" {
                return Val::Inst(ty); // The stub does not list all cases.
            }
        }
        if up {
            return Val::None;
        }
        // A member of a project type could be meant as well.
        if ty == Ty::Unknown && self.declared.contains(name) {
            return Val::None;
        }
        if fixed && self.rules().basic() {
            return Val::None;
        }
        let found = self.extended(&ty, name, at);
        self.group(found, arity)
    }

    /// Arguments of a type of the stub that has this name.
    fn stands<'t>(&self, ty: &'t Ty, name: &str) -> Option<&'t [Ty]> {
        match ty {
            Ty::Own(n, args) if self.types[*n].name == name && self.foreign(ty) => Some(args),
            _ => None,
        }
    }

    /// Whether an unknown receiver reads like a type or a namespace.
    fn looks_static(&self, (file, row): Id) -> bool {
        let row = self.row((file, row));
        let upper = self.rules().basic() || text(&row[2]).starts_with(char::is_uppercase);
        match text(&row[0]) {
            "N" => upper,
            "M" => upper && self.looks_static((file, number(&row[1]))),
            "V" | "NM" => self.looks_static((file, number(&row[1]))),
            _ => row.is_null(),
        }
    }

    /// Extension members that accept a receiver of this type.
    fn extended(&self, ty: &Ty, name: &str, at: Id) -> Vec<Cand> {
        let mut found = Vec::new();
        for def in self.rules().extensions(self, at, name) {
            let receiver = self.receiver(def);
            let mut bind = Binding::new();
            self.infer(&receiver, ty, &mut bind);
            let owner = self.owner(def).filter(|_| !has_receiver(self.def(def)));
            let on = owner.unwrap_or(def);
            let wanted = open(apply(receiver, &bind), on);
            // The import vouches for a receiver from outside, but not against a
            // type of the project.
            let foreign = matches!(ty, Ty::Unknown | Ty::Ext(_)) && self.foreign(&wanted);
            let foreign = foreign && !(self.rules().basic() && self.apart(ty, &wanted));
            if self.allowed(on, &bind) && (foreign || self.fits(ty, &wanted) >= Fit::Yes) {
                found.push(Cand {
                    def,
                    bind,
                    depth: 0,
                    extends: true,
                });
            }
        }
        if found.len() > 1 && !self.rules().overloads() {
            // The extension of the most specific type wins.
            // Those of a package win over the standard library.
            if found.iter().any(|c| c.def.0 != 0) {
                found.retain(|c| c.def.0 != 0);
            }
            let on = |c: &Cand| apply(self.receiver(c.def), &c.bind);
            let bound = |c: &Cand| {
                let own = self.owner(c.def).map(|o| rows(&self.def(o)["g"]));
                own.into_iter()
                    .flatten()
                    .any(|g| rows(&g[1]).next().is_some())
            };
            let best = found.iter().find(|a| {
                let mut others = found.iter().filter(|b| b.def != a.def);
                others.all(|b| match (on(a), on(b)) {
                    (x, y) if x == y => bound(a) && !bound(b),
                    (x, y) => self.narrower(&x, &y),
                })
            });
            return best.map_or(vec![], |b| vec![b.clone()]);
        }
        found
    }

    /// Whether a value is certainly not of this type, though not all its base types are
    /// known.
    fn apart(&self, given: &Ty, wanted: &Ty) -> bool {
        match (given, wanted) {
            (Ty::Ext(_), Ty::Own(n, _)) => {
                let info = &self.types[*n];
                self.foreign(wanted)
                    && (matches!(info.kind, "struct" | "enum" | "delegate")
                        || matches!(info.name, "String" | "Array" | "List" | "Dictionary"))
            }
            (Ty::Own(own, _), Ty::Own(n, _)) if !self.foreign(given) && self.foreign(wanted) => {
                let (own, info) = (&self.types[*own], &self.types[*n]);
                own.kind == "class"
                    && !own.members.contains_key("implicit")
                    && (info.kind == "struct" || info.name == "String")
            }
            // Conversions from a string are rare, interfaces of it are not.
            (Ty::Own(n, _), Ty::Ext(path)) => {
                let name = path.rsplit('.').next().unwrap_or_default();
                self.types[*n].name == "String" && self.foreign(given) && !name.starts_with('i')
            }
            _ => false,
        }
    }

    /// The type that an extension member accepts.
    fn receiver(&self, def: Id) -> Ty {
        let own = self.def(def);
        if has_receiver(own) {
            return self.ty(def.0, number(&own["a"][0][1]));
        }
        let owner = self.owner(def).map(|o| (o, number(&self.def(o)["e"])));
        owner.map_or(Ty::Unknown, |(o, row)| self.ty(o.0, row))
    }

    /// Whether a type comes from outside the project.
    fn foreign(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Ext(_) | Ty::Open => true,
            Ty::Own(n, _) => self.types[*n].parts.first().is_some_and(|p| p.0 == 0),
            _ => false,
        }
    }

    // Rows

    pub fn eval(&self, id: Id) -> Val {
        if id.1 == 0 {
            return Val::None;
        }
        // A call chain is as deep as it is long, so start at its head.
        let mut chain = vec![id];
        while let Some(&(file, row)) = chain.last() {
            let next = head(self.row((file, row)));
            let nesting = self.state.nesting.get();
            let known = || self.state.known((file, next), nesting).is_some();
            if next == 0 || known() || chain.len() > 2000 {
                break;
            }
            chain.push((file, next));
        }
        let mut value = Val::None;
        for id in chain.into_iter().rev() {
            value = self.step(id);
        }
        value
    }

    /// Forget what holds only in the last file. Positions are those of `Files`.
    pub fn begin(&self, position: usize) {
        if self.state.file.replace(Some(position)) != Some(position) {
            self.state.own.borrow_mut().clear();
        }
    }

    fn step(&self, id: Id) -> Val {
        let state = &self.state;
        let nesting = state.nesting.get();
        let first = state.head.get() == Some(id);
        let at = nesting - usize::from(first && nesting > 0);
        if let Some((value, more)) = state.known(id, at) {
            match more {
                Some(more) => state.deepen(at + more),
                None => self.meets(true),
            }
            return value;
        }
        if nesting == 0 {
            state.steps.set(0);
            state.drafts.borrow_mut().clear();
        }
        if state.steps.get() > MAX_STEPS {
            if let Some(value) = state.drafts.borrow().get(&id) {
                state.cut();
                self.meets(true);
                return value.clone();
            }
        }
        if nesting >= MAX_NESTING || !state.active.borrow_mut().insert(id) {
            state.cut();
            self.meets(true);
            return Val::None;
        }
        let head = Some((id.0, head(self.row(id)))).filter(|head| head.1 != 0);
        let head = state.head.replace(head);
        let deepest = state.deepest.replace(nesting);
        let before = state.cuts.get();
        state.nesting.set(nesting + 1);
        let (value, cyclic) = self.watched(|| self.compute(id));
        state.nesting.set(nesting);
        state.head.set(head);
        let more = state.deepest.get() - nesting;
        state.deepen(deepest);
        state.active.borrow_mut().remove(&id);
        if state.bare.get() {
            return value;
        }
        let kept = value.clone();
        if !cyclic {
            state.values.borrow_mut().insert(id, (kept, more));
            return value;
        }
        // Counting only these, the count does not depend on what is known.
        state.steps.set(state.steps.get() + 1);
        if state.cuts.get() == before || nesting == 0 {
            state.own.borrow_mut().insert(id, kept);
        } else {
            state.drafts.borrow_mut().insert(id, kept);
        }
        value
    }

    fn compute(&self, id: Id) -> Val {
        let row = self.row(id);
        let file = id.0;
        let def = |value: &Value| value.as_u64().map(|d| d as usize);
        let types =
            |list: &Value| -> Vec<Ty> { rows(list).map(|t| self.ty(file, number(t))).collect() };
        match text(&row[0]) {
            // Type by path: scope, path, arguments.
            "T" => self.path(file, def(&row[1]), text(&row[2]), types(&row[3])),
            // Attribute: scope, path, arguments. Its class can have a longer name.
            "AT" => {
                let short = text(&row[2]);
                let end = match self.rules().basic() {
                    true => "attribute",
                    false => "Attribute",
                };
                for path in [&format!("{short}{end}"), short] {
                    let found = self.path(file, def(&row[1]), path, types(&row[3]));
                    if let Val::Type(ty @ Ty::Own(..)) = &found {
                        let line = self.line(ty).0;
                        if line.iter().any(|(t, _)| match t {
                            Ty::Own(n, _) => {
                                let name = self.types[*n].name;
                                name.ends_with(end) || name.ends_with("Attribute")
                            }
                            Ty::Ext(path) => path.ends_with(end),
                            _ => false,
                        }) {
                            return found;
                        }
                    }
                }
                Val::None
            }
            // Type of the standard library: name, arguments.
            "S" => {
                let args = types(&row[2]);
                Val::Type(match self.standard(text(&row[1]), args.len()) {
                    Some(ty) => Ty::Own(ty, args),
                    None => Ty::Ext(text(&row[1]).to_owned()),
                })
            }
            // Tuple type: elements, names.
            "(" => {
                let names = rows(&row[2]).map(|n| text(n).to_owned()).collect();
                Val::Type(Ty::Tuple(types(&row[1]), names))
            }
            // Nullable type. Only value types differ from their nullable form.
            "?" => {
                let ty = self.ty(file, number(&row[1]));
                Val::Type(self.nullable(ty))
            }
            // Value that is not null.
            "!" => {
                let ty = self.ty(file, number(&row[1]));
                Val::Inst(self.present(&ty).cloned().unwrap_or(ty))
            }
            // Function type: parameters, result.
            "K" => Val::Type(Ty::Fn(
                types(&row[1]),
                Box::new(self.ty(file, number(&row[2]))),
            )),
            // Value of a type, or of an expression that is stored in a variable.
            "v" => Val::Inst(self.ty(file, number(&row[1]))),
            // The type of an expression as a type.
            "#" => Val::Type(self.ty(file, number(&row[1]))),
            "null" => Val::Inst(Ty::Null),
            // Assigned name: setter, and what it is without one.
            "=" => match self.eval((file, number(&row[1]))) {
                Val::Group(found) => Val::Group(found),
                _ => self.eval((file, number(&row[2]))),
            },
            // Name: scope, name, number of type arguments.
            "N" => {
                let arity = def(&row[3]).unwrap_or(ANY);
                self.rules()
                    .name(self, file, def(&row[1]), text(&row[2]), arity, false)
            }
            // Member: receiver, name, number of type arguments, scope.
            "M" => {
                let owner = self.eval((file, number(&row[1])));
                if owner == Val::None && self.looks_static((file, number(&row[1]))) {
                    return Val::None;
                }
                let at = (file, def(&row[4]).unwrap_or(usize::MAX));
                if let (Val::Type(ty), true, true) =
                    (&owner, row[2] == "init", self.rules().labels())
                {
                    // The initializer of a struct may be implied.
                    if matches!(ty, Ty::Own(n, _) if !self.types[*n].members.contains_key("init")) {
                        return owner;
                    }
                }
                self.member(owner, text(&row[2]), def(&row[3]).unwrap_or(ANY), at)
            }
            // Function with these labels, as in `insert(_:at:)`.
            "LB" => match self.eval((file, number(&row[1]))) {
                Val::Group(mut list) => {
                    list.retain(|c| rows(&self.def(c.def)["a"]).map(|p| &p[3]).eq(rows(&row[2])));
                    self.group(list, ANY)
                }
                other => other,
            },
            // Call: callee, arguments, labels, type arguments, expected type.
            "C" => self.call(id, row),
            // Name in front of a member: name, member. A type wins over a value that is
            // named like it if the member is static.
            "NM" => {
                let value = self.eval((file, number(&row[1])));
                let name = self.row((file, number(&row[1])));
                if let (Val::Inst(ty @ Ty::Own(n, _)), Some(member), Some(own)) =
                    (&value, row[2].as_str(), row[3].as_str())
                {
                    // A local variable of VB.NET.
                    let fixed = self.types[*n].name == own && self.fixed(ty, member);
                    return if fixed { Val::Type(ty.clone()) } else { value };
                }
                let (Val::Group(list), Some(member)) = (&value, row[2].as_str()) else {
                    return value;
                };
                let [Cand { def: own, .. }] = list[..] else {
                    return value;
                };
                let ty = self.of(value.clone());
                if let Ty::Ext(path) = &ty {
                    // `Color.Red` where `Color` is a property of an unknown type `Color`.
                    let last = path.rsplit('.').next().unwrap_or_default();
                    return if name[2] == last { Val::None } else { value };
                }
                let same = matches!(&ty, Ty::Own(n, _) if name[2] == self.types[*n].name);
                match self.def(own)["k"] == "field" && same && self.fixed(&ty, member) {
                    true => Val::Type(ty),
                    false => value,
                }
            }
            // Index: receiver.
            "I" => {
                let ty = self.ty(file, number(&row[1]));
                let (found, _) = self.members(&ty, "[]", false);
                found.first().map_or(Val::None, |c| {
                    let result = self.ty(c.def.0, number(&self.def(c.def)["r"]));
                    Val::Inst(apply(result, &c.bind))
                })
            }
            // Operation on two values: operator, left, right.
            "B" => {
                let (left, right) = (
                    self.ty(file, number(&row[2])),
                    self.ty(file, number(&row[3])),
                );
                self.operation(text(&row[1]), left, right)
            }
            // Awaited value.
            "W" => match self.ty(file, number(&row[1])) {
                ty @ Ty::Own(..) => {
                    let names = ["Task", "ValueTask", "Future", "FutureOr"];
                    match self.arguments(&ty, &names) {
                        Some(args) => args.into_iter().next().map_or(Val::None, Val::Inst),
                        None => Val::Inst(ty),
                    }
                }
                _ => Val::None,
            },
            // Element of a collection.
            "E" => {
                let ty = self.ty(file, number(&row[1]));
                let ty = self.present(&ty).cloned().unwrap_or(ty);
                let names = [
                    "IEnumerable",
                    "IAsyncEnumerable",
                    "Iterable",
                    "Stream",
                    "Sequence",
                    "AsyncSequence",
                ];
                let literal = || {
                    // What an array literal for a Swift type can hold.
                    self.arguments(&ty, &["ExpressibleByArrayLiteral"])?;
                    let made = self
                        .members(&ty, "init", false)
                        .0
                        .into_iter()
                        .find(|c| self.def(c.def)["a"][0][3] == "arrayLiteral")?;
                    let list = self.ty(made.def.0, number(&self.def(made.def)["a"][0][1]));
                    self.arguments(&apply(list, &made.bind), &names)
                };
                let found = literal().or_else(|| self.arguments(&ty, &names));
                let found = found.and_then(|a| a.into_iter().next());
                found.map_or(Val::None, Val::Inst)
            }
            // Alternatives with a common type.
            "U" => {
                let all = types(&row[1]);
                let known: Vec<_> = all
                    .iter()
                    .filter(|t| !matches!(t, Ty::Unknown | Ty::Null))
                    .collect();
                let wide = |a: &&&Ty| known.iter().all(|b| self.fits(b, a) >= Fit::Yes);
                let first = known.first().filter(|_| self.rules().overloads());
                let common = known.iter().find(wide).or(first);
                common.map_or(Val::None, |t| Val::Inst((*t).clone()))
            }
            // Literal: its usual type, name of that type.
            "lit" => Val::Inst(self.ty(file, number(&row[1]))),
            // The first value, unless parts of its type are unknown.
            "O" => {
                let ty = self.ty(file, number(&row[1]));
                match some(&ty, &|t| matches!(t, Ty::Unknown)) {
                    true => Val::Inst(self.ty(file, number(&row[2]))),
                    false => Val::Inst(ty),
                }
            }
            "this" => match self.type_at((file, number(&row[1]))) {
                Some(ty) if self.types[ty].kind == "ext" => {
                    let id = self.types[ty].parts[0];
                    Val::Inst(self.ty(id.0, number(&self.def(id)["e"])))
                }
                Some(ty) => Val::Inst(self.itself(ty)),
                None => Val::None,
            },
            "base" => self
                .type_at((file, number(&row[1])))
                .map_or(Val::None, Val::Super),
            // Lambda: parameters, result.
            "L" => Val::Inst(Ty::Fn(
                types(&row[1]),
                Box::new(self.ty(file, number(&row[2]))),
            )),
            // Parameter of a lambda: expected type, position, number of parameters.
            "LP" => {
                let expected = self.ty(file, number(&row[1]));
                let types = self.function(&expected).map(|f| f.0).unwrap_or_default();
                match (types.get(number(&row[2])), &types[..]) {
                    // Several parameters take apart a tuple.
                    (_, [Ty::Tuple(parts, _)]) if number(&row[3]) > 1 => parts
                        .get(number(&row[2]))
                        .cloned()
                        .map_or(Val::None, Val::Inst),
                    (Some(ty), _) => Val::Inst(ty.clone()),
                    _ => Val::None,
                }
            }
            // Expected type of a lambda's result.
            "R" => {
                let expected = self.ty(file, number(&row[1]));
                let result = self.function(&expected).map(|f| f.1);
                result.map_or(Val::None, Val::Inst)
            }
            // Expected type of an argument: call, position.
            "X" => Val::Inst(self.expected((file, number(&row[1])), number(&row[2]))),
            // Component of a tuple, or parameter of a record.
            "()" => {
                let at = number(&row[2]);
                match self.ty(file, number(&row[1])) {
                    Ty::Tuple(types, _) => types.get(at).cloned().map_or(Val::None, Val::Inst),
                    Ty::Own(ty, args) => self.component(ty, &args, at),
                    _ => Val::None,
                }
            }
            // Associated value of an enum case: subject, case, position, count.
            "P" => {
                let ty = self.ty(file, number(&row[1]));
                let ty = match self.present(&ty) {
                    Some(inner) if row[2] == "some" => return Val::Inst(inner.clone()),
                    Some(inner) => inner.clone(),
                    None => ty,
                };
                let (found, _) = self.members(&ty, text(&row[2]), false);
                let Some(case) = found.first() else {
                    return if row[2] == "some" {
                        Val::Inst(ty)
                    } else {
                        Val::None
                    };
                };
                if number(&row[4]) != rows(&self.def(case.def)["a"]).count() {
                    return Val::None;
                }
                let payload = &self.def(case.def)["a"][number(&row[3])][1];
                Val::Inst(apply(self.ty(case.def.0, number(payload)), &case.bind))
            }
            // Function that is called without parentheses, or any other value.
            "V" => match self.eval((file, number(&row[1]))) {
                Val::Group(list) if self.functions(&list) => match self.pick(id, row, &list) {
                    Some(cand) => self.result(id, row, &cand),
                    None => Val::None,
                },
                Val::Group(list) => self.plain(&list).map_or(Val::None, |c| self.read(c)),
                other => other,
            },
            // Local function.
            "D" => Val::Group(vec![Cand {
                def: (file, number(&row[1])),
                bind: vec![],
                depth: 0,
                extends: false,
            }]),
            _ => Val::None,
        }
    }

    /// Whether a member belongs to the type and not to its instances.
    fn fixed(&self, ty: &Ty, member: &str) -> bool {
        let (found, _) = self.members(ty, member, false);
        found.first().is_some_and(|c| {
            let def = self.def(c.def);
            def["s"] == true || self.rules().basic() && is_type(text(&def["k"]))
        })
    }

    fn functions(&self, list: &[Cand]) -> bool {
        list.iter()
            .all(|c| matches!(text(&self.def(c.def)["k"]), "method" | "ctor"))
    }

    /// The function of a group whose parameters are those of a function type.
    fn delegated(&self, list: &[Cand], shape: &Ty) -> Option<Id> {
        if let [only] = list {
            return Some(only.def);
        }
        let (wanted, _) = self.function(shape)?;
        let types = |c: &Cand| -> Vec<Ty> {
            let skip = usize::from(c.extends);
            let own = rows(&self.def(c.def)["a"]).skip(skip);
            own.map(|p| apply(self.ty(c.def.0, number(&p[1])), &c.bind))
                .collect()
        };
        let mut found = list.iter().filter(|c| {
            let own = types(c);
            let mut pairs = wanted.iter().zip(&own);
            own.len() == wanted.len() && pairs.all(|(w, o)| self.fits(w, o) != Fit::No)
        });
        found
            .next()
            .filter(|_| found.next().is_none())
            .map(|c| c.def)
    }

    fn nullable(&self, ty: Ty) -> Ty {
        let value = match &ty {
            // Swift has optional values of all types.
            _ if self.rules().labels() => ty != Ty::Unknown,
            Ty::Own(n, _) => matches!(self.types[*n].kind, "struct" | "enum"),
            Ty::Tuple(..) => true,
            Ty::Param(id, name) => rows(&self.def(*id)["g"]).any(|g| g[0] == *name && g[2] == true),
            _ => false,
        };
        match self.standard("Nullable", 1) {
            Some(n) if value && self.present(&ty).is_none() => Ty::Own(n, vec![ty]),
            _ => ty,
        }
    }

    /// The type inside a nullable value type.
    fn present<'t>(&self, ty: &'t Ty) -> Option<&'t Ty> {
        match ty {
            Ty::Own(n, args) if self.types[*n].name == "Nullable" && self.foreign(ty) => {
                args.first()
            }
            _ => None,
        }
    }

    fn widens(&self, given: &Ty, wanted: &Ty) -> bool {
        let (Ty::Own(a, _), Ty::Own(b, _)) = (given, wanted) else {
            return false;
        };
        let rank = |n: usize| WIDER.iter().position(|w| *w == self.types[n].name);
        if self.rules().basic() {
            // An enumeration converts to numbers, a character to a string.
            let from = (self.types[*a].kind, self.types[*a].name);
            let to = self.types[*b].name;
            if from.0 == "enum" && self.foreign(wanted) && rank(*b).is_some_and(|r| r >= 4)
                || from.1 == "Char" && to == "String"
            {
                return true;
            }
        }
        self.foreign(given)
            && self.foreign(wanted)
            && match (rank(*a), rank(*b)) {
                (Some(a), Some(b)) => a < b,
                (Some(a), None) => a < 8 && self.types[*b].name == "Decimal",
                _ => false,
            }
    }

    /// Whether an array, span or string converts to a span or memory.
    fn views(&self, given: &Ty, wanted: &Ty) -> bool {
        let (Ty::Own(a, x), Ty::Own(b, y)) = (given, wanted) else {
            return false;
        };
        let same = || x.iter().zip(y).all(|(x, y)| self.fits(x, y) >= Fit::Maybe);
        self.foreign(given)
            && self.foreign(wanted)
            && match (self.types[*a].name, self.types[*b].name) {
                ("Array", "Span" | "ReadOnlySpan" | "Memory" | "ReadOnlyMemory")
                | ("Span", "ReadOnlySpan")
                | ("Memory", "ReadOnlyMemory") => same(),
                ("String", "ReadOnlySpan") => {
                    matches!(y.first(), Some(Ty::Own(n, _)) if self.types[*n].name == "Char")
                }
                _ => false,
            }
    }

    fn operation(&self, operator: &str, left: Ty, right: Ty) -> Val {
        if self.rules().labels() && self.foreign(&left) && self.foreign(&right) {
            // Next to another number, an integer is a literal.
            let whole = matches!(&left, Ty::Own(n, _) if self.types[*n].name == "Int");
            return Val::Inst(if whole { right } else { left });
        }
        if self.present(&left).or(self.present(&right)).is_some() {
            let inner = |ty: Ty| self.present(&ty).cloned().unwrap_or(ty);
            return match self.operation(operator, inner(left), inner(right)) {
                Val::Inst(ty) => Val::Inst(self.nullable(ty)),
                other => other,
            };
        }
        let name = |ty: &Ty| match ty {
            Ty::Own(n, _) => Some(self.types[*n].name),
            _ => None,
        };
        let names = (name(&left), name(&right));
        if operator == "+" && (names.0 == Some("String") || names.1 == Some("String")) {
            let ty = if names.0 == Some("String") {
                left
            } else {
                right
            };
            return Val::Inst(ty);
        }
        let rank = |n: Option<&str>| WIDER.iter().position(|w| Some(*w) == n);
        if let (Some(a), Some(b)) = (rank(names.0), rank(names.1)) {
            let ty = if a >= b { left } else { right };
            return match a.max(b) {
                0..=3 => self
                    .standard("Int32", 0)
                    .map_or(Val::None, |t| Val::Inst(Ty::Own(t, vec![]))),
                _ => Val::Inst(ty),
            };
        }
        for ty in [&left, &right] {
            let (found, _) = self.members(ty, &format!("op{operator}"), false);
            let fits = |c: &&Cand| {
                // An operator of an instance takes only the right side.
                let own: Vec<_> = rows(&self.def(c.def)["a"]).collect();
                let given = [&left, &right]
                    .into_iter()
                    .skip(2usize.saturating_sub(own.len()));
                own.into_iter().zip(given).all(|(p, given)| {
                    let ty = apply(self.ty(c.def.0, number(&p[1])), &c.bind);
                    self.fits(given, &ty) >= Fit::Yes
                })
            };
            if let Some(c) = found.iter().find(fits) {
                let result = self.ty(c.def.0, number(&self.def(c.def)["r"]));
                return Val::Inst(apply(result, &c.bind));
            }
        }
        match left == right && matches!(names.0, Some("Decimal")) {
            true => Val::Inst(left),
            false => match &left {
                Ty::Own(n, _) if left == right && self.types[*n].kind == "enum" => Val::Inst(left),
                _ => Val::None,
            },
        }
    }

    /// Parameter of a primary constructor, or entry of a dictionary.
    fn component(&self, ty: usize, args: &[Ty], at: usize) -> Val {
        let info = &self.types[ty];
        if info.name == "KeyValuePair" {
            return args.get(at).cloned().map_or(Val::None, Val::Inst);
        }
        for &id in &info.parts {
            if let Some(parameter) = self.def(id)["a"].get(at) {
                let ty = apply(
                    self.ty(id.0, number(&parameter[1])),
                    &self.bind(info_index(self, id, ty), args),
                );
                return Val::Inst(ty);
            }
        }
        Val::None
    }

    fn path(&self, file: usize, def: Option<usize>, path: &str, args: Vec<Ty>) -> Val {
        match self.named(file, def, path, args) {
            Val::Type(ty) => Val::Type(self.alias(ty)),
            other => other,
        }
    }

    /// A type by its path, which may be an alias.
    fn named(&self, file: usize, def: Option<usize>, path: &str, args: Vec<Ty>) -> Val {
        let mut parts = path.split('.').peekable();
        let mut value = Val::None;
        let mut first = true;
        while let Some(name) = parts.next() {
            let arity = match parts.peek() {
                Some(_) => ANY,
                None => args.len(),
            };
            value = if std::mem::take(&mut first) {
                self.rules().name(self, file, def, name, arity, true)
            } else {
                match value {
                    Val::Space(space) => self.rules().in_space(self, file, &space, name, arity),
                    Val::Type(ty) => {
                        let (found, _) = self.members(&ty, name, false);
                        match self.group(found, arity) {
                            Val::Group(_) => Val::None,
                            value => value,
                        }
                    }
                    _ => Val::None,
                }
            };
        }
        match value {
            Val::Type(Ty::Own(ty, own)) => {
                let args = if args.is_empty() { own } else { args };
                Val::Type(Ty::Own(ty, args))
            }
            Val::None => {
                // `System.Uri`, `io.File`, `Swift.Array`
                let (outer, name) = path.rsplit_once('.').unwrap_or_default();
                let known = outer.starts_with(char::is_lowercase)
                    || matches!(
                        outer.split('.').next(),
                        Some("System" | "Swift" | "Foundation")
                    );
                let known = known && !self.rules().basic()
                    || matches!(
                        outer.rsplit('.').next(),
                        Some("system" | "io" | "text" | "generic" | "threading" | "tasks")
                    );
                match self.standard(name, args.len()).filter(|_| known) {
                    Some(ty) => Val::Type(Ty::Own(ty, args)),
                    None if args.is_empty() => Val::Type(Ty::Ext(path.to_owned())),
                    None => Val::Type(Ty::Ext(format!("{path}`{}", args.len()))),
                }
            }
            other => other,
        }
    }

    // Calls

    fn call(&self, id: Id, row: &'a Value) -> Val {
        let file = id.0;
        let callee = match self.eval((file, number(&row[1]))) {
            Val::Type(ty) => Val::Type(self.alias(ty)),
            other => other,
        };
        match callee {
            Val::Type(Ty::Own(ty, args)) => {
                let written = rows(&row[4]).map(|t| self.ty(file, number(t)));
                let args = if args.is_empty() {
                    written.collect()
                } else {
                    args
                };
                Val::Inst(self.construct(id, ty, args))
            }
            Val::Type(ty) => Val::Inst(ty),
            Val::Group(list) => {
                let Some(cand) = self.pick(id, row, &list) else {
                    return Val::None;
                };
                let source = self.row((file, number(&row[1])));
                if self.def(cand.def)["v"] == true && source[0] == "M" {
                    // `-> Self` is the type of the receiver.
                    if let Val::Inst(ty) | Val::Type(ty) = self.eval((file, number(&source[1]))) {
                        let ty = self.only_for(cand.def).unwrap_or(ty);
                        return Val::Inst(self.present(&ty).cloned().unwrap_or(ty));
                    }
                }
                self.result(id, row, &cand)
            }
            Val::Inst(ty) => self.called(row, &ty),
            _ => Val::None,
        }
    }

    /// Result of calling a value. In VB.NET, a property can have empty parentheses.
    fn called(&self, row: &Value, ty: &Ty) -> Val {
        let empty = self.rules().basic() && rows(&row[2]).next().is_none();
        match self.function(ty) {
            None if empty => Val::Inst(ty.clone()),
            _ => self.invoke(ty),
        }
    }

    fn callable(&self, ty: &Ty) -> bool {
        let named = |name| !self.members(ty, name, false).0.is_empty();
        self.function(ty).is_some() || named("call") || named("callAsFunction")
    }

    /// Result of calling a value.
    fn invoke(&self, ty: &Ty) -> Val {
        if let Some((_, result)) = self.function(ty) {
            return Val::Inst(result);
        }
        for name in ["call", "callAsFunction"] {
            if let [only] = &self.members(ty, name, false).0[..] {
                let result = self.ty(only.def.0, number(&self.def(only.def)["r"]));
                return Val::Inst(apply(result, &only.bind));
            }
        }
        if self.rules().basic() {
            if let Some(index) = self.members(ty, "[]", false).0.first() {
                let result = self.ty(index.def.0, number(&self.def(index.def)["r"]));
                return Val::Inst(apply(result, &index.bind));
            }
        }
        Val::None
    }

    /// Infer missing type arguments from the arguments of an unnamed constructor.
    fn construct(&self, id: Id, ty: usize, args: Vec<Ty>) -> Ty {
        let info = &self.types[ty];
        if info.generics.is_empty() || !args.is_empty() {
            return Ty::Own(ty, args);
        }
        let row = self.row(id);
        let itself = self.itself(ty);
        let made = info.members.get("init").into_iter().flatten();
        let found: Vec<_> = made.filter(|d| self.accepts(**d, row, false)).collect();
        let mut bind = Binding::new();
        if let [only] = found[..] {
            self.infer_call(id, row, *only, false, ALL, &mut bind);
        }
        self.forget(apply(itself, &bind), info.parts[0])
    }

    /// Replace parameters of a declaration that nothing has bound.
    fn forget(&self, ty: Ty, own: Id) -> Ty {
        map(ty, &|ty| match ty {
            Ty::Param(id, _) if id == own => Ty::Unknown,
            other => other,
        })
    }

    fn result(&self, id: Id, row: &'a Value, cand: &Cand) -> Val {
        let def = self.def(cand.def);
        match text(&def["k"]) {
            "ctor" => {
                let owner = self.owner(cand.def).and_then(|o| self.type_at(o));
                return owner.map_or(Val::None, |ty| {
                    let mut bind = cand.bind.clone();
                    self.infer_call(id, row, cand.def, false, ALL, &mut bind);
                    let first = self.types[ty].parts[0];
                    Val::Inst(self.forget(apply(self.itself(ty), &bind), first))
                });
            }
            "case" => return self.read(cand),
            "field" => return self.called(row, &self.of(self.read(cand))),
            _ => {}
        }
        let mut bind = cand.bind.clone();
        let result = self.ty(cand.def.0, number(&def["r"]));
        if mentions(&result, cand.def) {
            self.explicit(id.0, row, cand.def, &mut bind);
            self.infer_call(id, row, cand.def, cand.extends, ALL, &mut bind);
        }
        let result = self.forget(apply(result, &bind), cand.def);
        match self.basic_index(row, cand.def) {
            true => self.invoke(&result),
            false => Val::Inst(result),
        }
    }

    /// Whether the arguments are for the result, as in `Names(0)` with a function
    /// `Names()`.
    fn basic_index(&self, row: &Value, def: Id) -> bool {
        let given = rows(&row[2]).next().is_some();
        given && self.rules().basic() && rows(&self.def(def)["a"]).next().is_none()
    }

    /// Bind type arguments that the call writes.
    fn explicit(&self, file: usize, row: &Value, def: Id, bind: &mut Binding) {
        for (own, given) in rows(&self.def(def)["g"]).zip(rows(&row[4])) {
            bind.push((def, text(&own[0]).to_owned(), self.ty(file, number(given))));
        }
    }

    /// Parameter position for each argument, if the call can bind at all.
    fn slots(&self, def: Id, row: &Value, extends: bool) -> Option<Vec<usize>> {
        let own = self.def(def);
        let skip = usize::from(extends && has_receiver(own));
        let parameters: Vec<_> = rows(&own["a"]).collect();
        let flag = |i: usize, bit: u64| {
            parameters
                .get(i)
                .is_some_and(|p| p[2].as_u64().unwrap_or_default() & bit != 0)
        };
        let labels = self.rules().labels();
        let mut used = vec![false; parameters.len()];
        used.iter_mut().take(skip).for_each(|u| *u = true);
        let mut slots = Vec::new();
        let mut at = skip;
        for (label, _) in rows(&row[3]).zip(rows(&row[2])) {
            let label = label.as_str();
            let slot = if labels {
                // Swift: arguments keep their order and optional ones are skipped.
                // A trailing closure is marked `{` and matches any function.
                loop {
                    let parameter = parameters.get(at)?;
                    let own = parameter[3].as_str().filter(|l| *l != "_");
                    let free = label == Some("{") && {
                        let ty = self.ty(def.0, number(&parameter[1]));
                        let ty = self.present(&ty).unwrap_or(&ty);
                        let unknown = matches!(ty, Ty::Unknown | Ty::Ext(_));
                        unknown && !flag(at, OPTIONAL) || self.function(ty).is_some()
                    };
                    if own == label || free {
                        break at;
                    }
                    if flag(at, VARIADIC) && label.is_none() && used[at] {
                        break at;
                    }
                    if !flag(at, OPTIONAL | VARIADIC) && !used[at] {
                        return None;
                    }
                    at += 1;
                }
            } else if let Some(label) = label {
                parameters.iter().position(|p| p[0] == label)?
            } else {
                while flag(at, NAMED) {
                    at += 1;
                }
                (at < parameters.len()).then_some(at)?
            };
            if used[slot] && !flag(slot, VARIADIC) {
                return None;
            }
            used[slot] = true;
            slots.push(slot);
            if (labels || slot == at) && !flag(slot, VARIADIC) {
                at = slot + 1;
            }
        }
        let missing = |i: usize| !used[i] && !flag(i, OPTIONAL | VARIADIC);
        (!(0..parameters.len()).any(missing)).then_some(slots)
    }

    fn accepts(&self, def: Id, row: &Value, extends: bool) -> bool {
        self.slots(def, row, extends).is_some()
    }

    /// Bind the type parameters of a function from the arguments of a call. Lambdas
    /// come last. `limit` is an argument to leave out and the end of the lambdas.
    fn infer_call(
        &self,
        id: Id,
        row: &Value,
        def: Id,
        extends: bool,
        limit: (Option<usize>, usize),
        bind: &mut Binding,
    ) {
        let Some(slots) = self.slots(def, row, extends) else {
            return;
        };
        let own = self.def(def);
        let arguments: Vec<_> = rows(&row[2]).map(number).collect();
        let lambda = |row: usize| self.row((id.0, row))[0] == "L";
        for late in [false, true] {
            for (at, (&argument, &slot)) in arguments.iter().zip(&slots).enumerate() {
                if lambda(argument) != late || limit.0 == Some(at) || late && at >= limit.1 {
                    continue;
                }
                let parameter = self.ty(def.0, number(&own["a"][slot][1]));
                if !generic(&parameter) {
                    continue;
                }
                let given = self.ty(id.0, argument);
                self.infer(&spread(&own["a"][slot], parameter, &given), &given, bind);
            }
        }
    }

    /// Match a declared type against a concrete one.
    fn infer(&self, own: &Ty, given: &Ty, bind: &mut Binding) {
        self.infer_in(own, given, bind, 0);
    }

    /// `within` counts the function types around. A delegate can take itself.
    fn infer_in(&self, own: &Ty, given: &Ty, bind: &mut Binding, within: usize) {
        if within > MAX_FUNCTIONS || !generic(own) {
            return;
        }
        match (own, given) {
            (_, Ty::Unknown | Ty::Null) => {}
            (Ty::Param(id, name), _) => {
                if !bind.iter().any(|(i, n, _)| i == id && n == name) {
                    bind.push((*id, name.clone(), given.clone()));
                }
            }
            (Ty::Tuple(a, _), Ty::Tuple(b, _)) => {
                a.iter()
                    .zip(b)
                    .for_each(|(a, b)| self.infer_in(a, b, bind, within));
            }
            _ if self.present(own).is_some() && self.present(given).is_none() => {
                if let Some(own) = self.present(own) {
                    self.infer_in(own, given, bind, within);
                }
            }
            (Ty::Own(number, args), Ty::Own(..) | Ty::Param(..))
                if self.function(own).is_none() =>
            {
                let line = self.line(given).0;
                let found = line.iter().find_map(|(ty, _)| match ty {
                    Ty::Own(n, args) if n == number => Some(args),
                    _ => None,
                });
                for (a, b) in args.iter().zip(found.into_iter().flatten()) {
                    self.infer_in(a, b, bind, within);
                }
            }
            _ => {
                if let (Some(a), Some(b)) = (self.function(own), self.function(given)) {
                    a.0.iter()
                        .zip(&b.0)
                        .for_each(|(a, b)| self.infer_in(a, b, bind, within + 1));
                    self.infer_in(&a.1, &b.1, bind, within + 1);
                }
            }
        }
    }

    /// The type that a call expects for one argument.
    fn expected(&self, id: Id, at: usize) -> Ty {
        let row = self.row(id);
        let lambda = |list: &[Cand]| {
            let argument = (id.0, number(&row[2][at]));
            let several = list.len() > 1 && self.row(argument)[0] == "L";
            several
                .then(|| self.parameters(id, row, list, at))
                .flatten()
        };
        let agreed = |list: &[Cand]| {
            if !self.rules().labels() {
                return None;
            }
            let fits = self.rated(id, row, list).0;
            let mut types = fits.iter().map(|f| self.wanted(id, row, f.cand, at));
            let first = types.next()?;
            types.all(|t| t == first).then_some(first)
        };
        let cand = match self.eval((id.0, number(&row[1]))) {
            Val::Group(list) => match lambda(&list) {
                Some(ty) => return ty,
                None => match self.pick(id, row, &list) {
                    None => return agreed(&list).unwrap_or(Ty::Unknown),
                    found => found,
                },
            },
            Val::Type(ty) if self.rules().labels() && self.memberwise(&ty, row, at).is_some() => {
                return self.memberwise(&ty, row, at).unwrap_or(Ty::Unknown);
            }
            Val::Type(Ty::Own(ty, args)) => {
                let made = self.types[ty].members.get("init").into_iter().flatten();
                let fits = made.filter(|d| self.accepts(**d, row, false));
                let list: Vec<_> = fits
                    .map(|&def| Cand {
                        def,
                        bind: if args.is_empty() {
                            vec![]
                        } else {
                            self.bind(ty, &args)
                        },
                        depth: 0,
                        extends: false,
                    })
                    .collect();
                match &list[..] {
                    [only] => Some(only.clone()),
                    _ => return agreed(&list).unwrap_or(Ty::Unknown),
                }
            }
            Val::Inst(ty) => {
                let types = self.function(&ty).map(|f| f.0).unwrap_or_default();
                return types.get(at).cloned().unwrap_or(Ty::Unknown);
            }
            _ => None,
        };
        cand.map_or(Ty::Unknown, |cand| self.wanted(id, row, &cand, at))
    }

    /// The type of the field that an argument sets in a struct without initializers.
    fn memberwise(&self, ty: &Ty, row: &Value, at: usize) -> Option<Ty> {
        let Ty::Own(n, args) = ty else {
            return None;
        };
        let info = &self.types[*n];
        let label = row[3][at].as_str()?;
        let mut fields = info.members.get(label)?.iter().filter(|d| {
            let def = self.def(**d);
            def["k"] == "field" && def["s"] != true
        });
        let field = *fields.next().filter(|_| fields.next().is_none())?;
        let plain = info.kind == "struct" && !info.members.contains_key("init");
        let ty = self.ty(field.0, number(&self.def(field)["t"]));
        plain.then(|| apply(ty, &self.bind(*n, args)))
    }

    /// Parameter types that all overloads give to a lambda. The overload itself can
    /// depend on the body of the lambda.
    fn parameters(&self, id: Id, row: &'a Value, list: &[Cand], at: usize) -> Option<Ty> {
        let count = rows(&self.row((id.0, number(&row[2][at])))[1]).count();
        let mut found: Option<Vec<Ty>> = None;
        for cand in list {
            let own = self.def(cand.def);
            if own["k"] == "field" || !self.accepts(cand.def, row, cand.extends) {
                continue;
            }
            let ty = self.wanted(id, row, cand, at);
            let Some((types, _)) = self.function(&ty).filter(|f| f.0.len() == count) else {
                continue;
            };
            if found.as_ref().is_some_and(|f| *f != types) {
                return None;
            }
            found = Some(types);
        }
        found.map(|types| Ty::Fn(types, Box::new(Ty::Unknown)))
    }

    /// The type of the parameter that takes an argument of a call.
    fn wanted(&self, id: Id, row: &'a Value, cand: &Cand, at: usize) -> Ty {
        let def = self.def(cand.def);
        if def["k"] == "field" {
            let ty = self.of(self.read(cand));
            let types = self.function(&ty).map(|f| f.0).unwrap_or_default();
            return types.get(at).cloned().unwrap_or(Ty::Unknown);
        }
        let Some(slots) = self.slots(cand.def, row, cand.extends) else {
            return Ty::Unknown;
        };
        let Some(parameter) = slots.get(at).map(|&slot| &def["a"][slot]) else {
            return Ty::Unknown;
        };
        let ty = self.ty(cand.def.0, number(&parameter[1]));
        let ty = spread(parameter, ty, &Ty::Unknown);
        let mut bind = cand.bind.clone();
        if generic(&ty) {
            self.explicit(id.0, row, cand.def, &mut bind);
            self.infer_call(id, row, cand.def, cand.extends, (Some(at), at), &mut bind);
            if self.rules().labels() && mentions(&apply(ty.clone(), &bind), cand.def) {
                let result = self.ty(cand.def.0, number(&def["r"]));
                self.infer(&result, &self.ty(id.0, number(&row[5])), &mut bind);
            }
        }
        self.forget(apply(ty, &bind), cand.def)
    }

    /// Whether a private declaration is out of sight.
    fn hidden(&self, def: Id, file: usize, at: &Value) -> bool {
        self.def(def)["h"] == true && def.0 != 0 && {
            let own = self.owner(def).and_then(|o| self.type_at(o));
            let mut around = self.around(file, at.as_u64().map(|d| d as usize));
            !around.any(|i| self.type_at(i) == own)
        }
    }

    /// The function that a call selects.
    fn pick(&self, id: Id, row: &'a Value, list: &[Cand]) -> Option<Cand> {
        if let ([only], false) = (list, self.rules().overloads()) {
            return Some(only.clone()).filter(|c| !c.extends || self.accepts(c.def, row, true));
        }
        let callee = self.row((id.0, number(&row[1])));
        let away = |c: &Cand| callee[0] == "M" && self.hidden(c.def, id.0, &callee[4]);
        if list.iter().any(away) {
            let list: Vec<_> = list.iter().filter(|c| !away(c)).cloned().collect();
            return self.pick(id, row, &list);
        }
        if let Some(found) = self.choose(id, row, list) {
            return found.or_else(|| self.wanted_result(id, row, list));
        }
        // Without an applicable method, an extension can match.
        if callee[0] == "M" && !list.iter().any(|c| c.extends) {
            let ty = self.ty(id.0, number(&callee[1]));
            let at = (id.0, callee[4].as_u64().map_or(usize::MAX, |d| d as usize));
            // The stub names a member, but maybe not all of its overloads.
            let written = rows(&row[4]).next().is_some();
            let hidden = self.foreign(&ty) && !list.is_empty() && !written;
            if !hidden {
                let found = self.extended(&ty, text(&callee[2]), at);
                if let Some(found) = self.choose(id, row, &found) {
                    return found;
                }
            }
        }
        if self.rules().basic() && callee[0] == "N" {
            // An extension of the type around the call, without `Me`.
            let def = callee[1].as_u64().map(|d| d as usize);
            let own = self.around(id.0, def).find_map(|i| self.type_at(i));
            let own = own.filter(|t| self.types[*t].kind != "enum");
            let at = (id.0, def.unwrap_or(usize::MAX));
            let found = own.map(|t| self.extended(&self.itself(t), text(&callee[2]), at));
            if let Some(found) = self.choose(id, row, &found.unwrap_or_default()) {
                return found;
            }
        }
        // A conversion that is not known may still allow the only one with this shape.
        let mut fits = list.iter().filter(|c| {
            self.def(c.def)["k"] != "field"
                && self.arity(c.def, row)
                && self.accepts(c.def, row, c.extends)
        });
        if let Some(first) = fits.next() {
            return fits.next().is_none().then(|| first.clone());
        }
        let mut plain = list.iter().filter(|c| self.basic_index(row, c.def));
        plain.next().cloned()
    }

    /// The declared result, whatever its type arguments are.
    fn returns(&self, cand: &Cand) -> Ty {
        let result = self.ty(cand.def.0, number(&self.def(cand.def)["r"]));
        open(apply(result, &cand.bind), cand.def)
    }

    /// The only overload whose result is what the code around the call expects.
    fn wanted_result(&self, id: Id, row: &'a Value, list: &[Cand]) -> Option<Cand> {
        let expected = self.ty(id.0, number(&row[5]));
        if !self.rules().labels() || expected == Ty::Unknown {
            return None;
        }
        let fits = |c: &&Cand| self.fits(&self.returns(c), &expected) >= Fit::Yes;
        let left: Vec<_> = list.iter().filter(fits).cloned().collect();
        match left.len() < list.len() {
            true => self.choose(id, row, &left).flatten(),
            false => None,
        }
    }

    /// Name of a member that is written without its type, as in `.red` or `.rgb(1)`.
    fn implicit(&self, file: usize, row: usize) -> Option<&'a str> {
        let mut row = self.row((file, row));
        if row[0] == "C" {
            row = self.row((file, number(&row[1])));
        }
        let owner = self.row((file, number(&row[1])));
        let own =
            row[0] == "M" && owner[0] == "#" && { self.row((file, number(&owner[1])))[0] == "X" };
        own.then(|| text(&row[2]))
    }

    /// Whether the type parameters agree with those that the call writes, or can be
    /// inferred from its arguments.
    fn arity(&self, def: Id, row: &Value) -> bool {
        let own = self.def(def);
        let written = rows(&row[4]).count();
        if !self.rules().overloads() || written > 0 {
            return !self.rules().overloads() || rows(&own["g"]).count() == written;
        }
        // Without labels, results do not take part in inference.
        let given = |name: &Value| {
            let own = |t: &Ty| match t {
                Ty::Param(id, n) => *id == def && name == n,
                // Arguments of unknown types are lost.
                other => matches!(other, Ty::Ext(path) if path.contains('`')),
            };
            rows(&self.def(def)["a"]).any(|p| some(&self.ty(def.0, number(&p[1])), &own))
        };
        self.rules().labels() || rows(&own["g"]).all(|g| given(&g[0]))
    }

    /// `None` without an applicable candidate, `Some(None)` if several remain.
    fn choose(&self, id: Id, row: &'a Value, list: &[Cand]) -> Option<Option<Cand>> {
        let (mut fits, given) = self.rated(id, row, list);
        let expected = self.ty(id.0, number(&row[5]));
        if fits.len() > 1 && self.rules().labels() && expected != Ty::Unknown {
            let suits = |f: &Rated<'_>| self.fits(&self.returns(f.cand), &expected) != Fit::No;
            if fits.iter().any(suits) {
                fits.retain(suits);
            }
        }
        match &fits[..] {
            [] => return None,
            [only] => return Some(Some(only.cand.clone())),
            _ => {}
        }
        let best = |fits: &[Rated<'_>]| {
            let mut best = fits.iter().filter(|a| {
                let mut others = fits.iter().filter(|b| !std::ptr::eq(*a, *b));
                others.all(|b| self.better(id.0, &given, a, b))
            });
            best.next().map(|f| f.cand.clone())
        };
        let found = best(&fits);
        if found.is_none() && self.rules().labels() {
            // With `await`, the asynchronous one is meant.
            fits.retain(|f| (self.def(f.cand.def)["y"] == true) == (row[6] == true));
            return Some(best(&fits));
        }
        Some(found)
    }

    /// The candidates that accept the arguments, and those arguments.
    fn rated<'c>(
        &self,
        id: Id,
        row: &'a Value,
        list: &'c [Cand],
    ) -> (Vec<Rated<'c>>, Vec<(usize, Ty)>) {
        let callable = |c: &&Cand| match text(&self.def(c.def)["k"]) {
            "method" | "ctor" | "func" => self.accepts(c.def, row, c.extends),
            "field" => {
                let ty = self.of(self.read(c));
                let ty = self.present(&ty).cloned().unwrap_or(ty);
                matches!(ty, Ty::Unknown | Ty::Ext(_) | Ty::Param(..)) || self.callable(&ty)
            }
            _ => true,
        };
        let arity = |c: &&Cand| self.arity(c.def, row);
        let mut left: Vec<_> = list.iter().filter(callable).filter(arity).collect();
        let field = |c: &&Cand| self.def(c.def)["k"] == "field";
        if self.rules().labels() && !left.iter().all(field) {
            left.retain(|c| !field(c));
        }
        if let ([cand], true) = (
            &left[..],
            left.iter().all(|c| self.def(c.def)["k"] != "method"),
        ) {
            let (written, types, rates) = (vec![], vec![], vec![]);
            return (
                vec![Rated {
                    cand,
                    written,
                    types,
                    rates,
                }],
                vec![],
            );
        }
        let mut given: Vec<_> = rows(&row[2])
            .map(|a| (number(a), self.argument(id.0, number(a))))
            .collect();
        // The receiver of an extension method counts as an argument.
        let callee = self.row((id.0, number(&row[1])));
        let receiver = left
            .iter()
            .all(|c| c.extends && has_receiver(self.def(c.def)))
            && callee[0] == "M";
        if receiver {
            let row = number(&callee[1]);
            given.insert(0, (row, self.ty(id.0, row)));
        }
        let mut fits: Vec<Rated<'_>> = Vec::new();
        for cand in left {
            let mut slots = self.slots(cand.def, row, cand.extends).unwrap_or_default();
            if receiver {
                slots.insert(0, 0);
            }
            let own = self.def(cand.def);
            let mut bind = cand.bind.clone();
            if rows(&own["g"]).next().is_some() {
                self.explicit(id.0, row, cand.def, &mut bind);
                self.infer_call(id, row, cand.def, cand.extends, (None, 0), &mut bind);
                if !self.allowed(cand.def, &bind) {
                    continue;
                }
            }
            let (mut written, mut types) = (Vec::new(), Vec::new());
            for (slot, (_, given)) in slots.iter().zip(&given) {
                let ty = self.ty(cand.def.0, number(&own["a"][*slot][1]));
                let ty = spread(&own["a"][*slot], ty, given);
                types.push(open(apply(ty.clone(), &bind), cand.def));
                written.push(ty);
            }
            let rate = |((row, given), ty): (&(usize, Ty), &Ty)| self.rate(id.0, *row, given, ty);
            let mut rates: Vec<_> = given.iter().zip(&types).map(rate).collect();
            for (at, slot) in slots.iter().enumerate().filter(|_| self.rules().labels()) {
                let parameter = number(&own["a"][*slot][1]);
                let function = matches!(types.get(at), Some(Ty::Fn(..)));
                if function
                    && !self.is_async(cand.def.0, parameter)
                    && self.waits(id.0, given[at].0)
                {
                    rates[at] = Fit::No;
                }
            }
            if !rates.contains(&Fit::No) {
                fits.push(Rated {
                    cand,
                    written,
                    types,
                    rates,
                });
            }
        }
        // Methods of a derived type win over those of its base.
        let sure = fits
            .iter()
            .filter(|f| f.rates.iter().all(|r| *r >= Fit::Yes));
        if let Some(near) = sure.map(|f| f.cand.depth).min() {
            fits.retain(|f| f.cand.depth <= near);
        }
        (fits, given)
    }

    /// Whether inferred type arguments meet the constraints of their parameters.
    fn allowed(&self, def: Id, bind: &Binding) -> bool {
        bind.iter().filter(|b| b.0 == def).all(|(_, name, value)| {
            let own = rows(&self.def(def)["g"]).find(|g| g[0] == *name);
            let reference = match value {
                Ty::Own(n, _) => matches!(self.types[*n].kind, "class" | "interface" | "delegate"),
                _ => false,
            };
            if reference && own.is_some_and(|g| g[2] == true) {
                return false;
            }
            let mut bounds = self.bounds(def, name).into_iter();
            bounds.all(|b| {
                let bound = apply(b, bind);
                if let (true, Ty::Param(..), Ty::Ext(path)) = (self.rules().labels(), value, &bound)
                {
                    let (line, open) = self.line(value);
                    let usual = ["Any", "AnyObject", "Sendable", "Copyable", "Escapable"];
                    return open
                        || usual.contains(&path.as_str())
                        || line.iter().any(|(t, _)| *t == bound);
                }
                if let (Ty::Own(a, _), Ty::Ext(path)) = (value, &bound) {
                    // All supertypes are known, and this is none of them.
                    let (line, open) = self.line(value);
                    let listed = line.iter().any(|(t, _)| *t == bound);
                    let own = self.types[*a].kind;
                    let usual = ["ISpanFormattable", "IConvertible", "ValueType", "Delegate"];
                    if !open && !listed && !self.foreign(value) && !usual.contains(&path.as_str()) {
                        return own == "delegate";
                    }
                }
                if let (Ty::Own(a, _), Ty::Own(b, _)) = (value, &bound) {
                    if self.types[*b].name == "Enum" && self.foreign(&bound) {
                        return self.types[*a].kind == "enum";
                    }
                }
                // The stub of C# does not list every interface.
                self.rules().overloads() && self.foreign(value) && self.foreign(&bound)
                    || self.fits(value, &bound) != Fit::No
            })
        })
    }

    /// Whether the type parameters of `a` have to meet all that those of `b` have to.
    fn stricter(&self, a: Id, b: Id) -> bool {
        let covers = |a: Id, b: Id| {
            let own = |id: Id| rows(&self.def(id)["g"]).map(|g| text(&g[0]));
            own(a).count() == own(b).count()
                && own(a).zip(own(b)).all(|(x, y)| {
                    let given = self.bounds(a, x);
                    let given: Vec<_> = given.iter().flat_map(|t| self.line(t).0).collect();
                    let mut wanted = self.bounds(b, y).into_iter();
                    wanted.all(|w| given.iter().any(|(t, _)| *t == w))
                })
        };
        covers(a, b) && !covers(b, a)
    }

    fn better(&self, file: usize, given: &[(usize, Ty)], a: &Rated<'_>, b: &Rated<'_>) -> bool {
        let last = |r: &Rated<'_>| self.def(r.cand.def)["z"] == true;
        if last(a) != last(b) {
            return last(b);
        }
        let mut wins = false;
        for (i, (row, _)) in given.iter().enumerate() {
            let (Some(x), Some(y)) = (a.types.get(i), b.types.get(i)) else {
                break;
            };
            if x == y {
                continue;
            }
            let rates = (a.rates[i], b.rates[i]);
            let source = self.row((file, *row));
            // `[:]` prefers a dictionary to a type parameter.
            if self.rules().labels() && source[0] == "lit" && rates.0.min(rates.1) >= Fit::Yes {
                let open = |r: &Rated<'_>| {
                    let ty = r.written.get(i).map(|t| self.present(t).unwrap_or(t));
                    matches!(ty, Some(Ty::Param(..)))
                };
                if open(a) != open(b) {
                    if open(a) {
                        return false;
                    }
                    wins = true;
                    continue;
                }
            }
            // For Swift, a conformance that is not declared anywhere hardly exists.
            let sure = rates.0 == Fit::Yes && self.rules().labels();
            if rates.1 == Fit::Maybe && (rates.0 == Fit::Same || sure) {
                wins = true;
                continue;
            }
            if rates.0 == Fit::Maybe || rates.1 == Fit::Maybe {
                return false;
            }
            let lambda = self.row((file, *row))[0] == "L";
            let ahead = match (self.function(x), self.function(y)) {
                (Some(x), Some(y)) if lambda => {
                    // A lambda with a value prefers a function that returns it.
                    let void = (self.is_void(&x.1), self.is_void(&y.1));
                    if x.1 == y.1 {
                        continue;
                    }
                    void == (false, true) || void.0 == void.1 && self.narrower(&x.1, &y.1)
                }
                _ => rates.0 > rates.1 || rates.0 == rates.1 && self.narrower(x, y),
            };
            if !ahead {
                return false;
            }
            wins = true;
        }
        if self.rules().labels() && !wins {
            // A closure without `await` prefers a parameter that is not `async`.
            let slow = |r: &Rated<'_>| {
                let list = rows(&self.def(r.cand.def)["a"]);
                list.filter(|p| self.is_async(r.cand.def.0, number(&p[1])))
                    .count()
            };
            if slow(a) != slow(b) {
                return slow(a) < slow(b);
            }
            let (x, y) = (a.cand.def, b.cand.def);
            if self.stricter(x, y) != self.stricter(y, x) {
                return self.stricter(x, y);
            }
        }
        wins || self.plainer(a, b)
            || {
                // Projects can hold copies of an extension. The closest one is meant.
                let path = self.files[file].path;
                let near = |c: &Cand| shared(path, self.files[c.def.0].path);
                let copies = a.cand.extends && b.cand.extends && a.written == b.written;
                copies && near(a.cand) > near(b.cand)
            }
            || {
                // Variants of one method under `#if`.
                a.cand.def < b.cand.def && self.variants(a.cand.def, b.cand.def)
            }
    }

    /// Whether two declarations next to each other differ only in their bodies.
    fn variants(&self, a: Id, b: Id) -> bool {
        let shape = |id: Id| -> Vec<_> {
            let own = rows(&self.def(id)["a"]).map(|p| self.ty(id.0, number(&p[1])));
            own.map(|t| {
                map(t, &|t| match t {
                    Ty::Param(own, name) if own == id => Ty::Param((0, 0), name),
                    other => other,
                })
            })
            .collect()
        };
        let (x, y) = (shape(a), shape(b));
        // Swift overloads by result and by `async`.
        let result = |id: Id| {
            (
                self.ty(id.0, number(&self.def(id)["r"])),
                &self.def(id)["y"],
            )
        };
        a.0 == b.0
            && self.owner(a) == self.owner(b)
            && x == y
            && !x.contains(&Ty::Unknown)
            && (!self.rules().labels() || result(a) == result(b))
    }

    fn is_span(&self, def: Id, parameter: &Value) -> bool {
        let ty = self.ty(def.0, number(&parameter[1]));
        matches!(ty, Ty::Own(n, _) if self.types[n].name == "ReadOnlySpan")
    }

    fn is_void(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Own(n, _) if matches!(self.types[*n].name, "Void" | "void"))
    }

    /// Whether everything that converts to `a` converts to `b`, but not the reverse.
    fn narrower(&self, a: &Ty, b: &Ty) -> bool {
        let open = |t: &Ty| matches!(t, Ty::Param(..) | Ty::Open);
        if open(a) != open(b) {
            return open(b);
        }
        self.fits(a, b) >= Fit::Yes && self.fits(b, a) == Fit::No
    }

    /// Between equal parameter types: no type parameters, no `params`, fewer defaults,
    /// or a more specific spelling such as `Task<T>` against `T`.
    fn plainer(&self, a: &Rated<'_>, b: &Rated<'_>) -> bool {
        let cost = |rated: &Rated<'_>| {
            let def = self.def(rated.cand.def);
            let list = || rows(&def["a"]);
            let flag = |p: &&Value, bit| p[2].as_u64().unwrap_or_default() & bit != 0;
            (
                usize::from(rows(&def["g"]).next().is_some()),
                list().filter(|p| flag(p, VARIADIC)).count(),
                // A span wins over an array.
                list()
                    .filter(|p| flag(p, VARIADIC) && !self.is_span(rated.cand.def, p))
                    .count(),
                list().count().saturating_sub(rated.types.len()),
            )
        };
        let costs = (cost(a), cost(b));
        if self.rules().basic() && (costs.0 .0, costs.0 .1) == (costs.1 .0, costs.1 .1) {
            // The spelling counts before the defaults.
            let pairs = || a.written.iter().zip(&b.written);
            let ahead = (
                pairs().any(|(x, y)| specific(x, y)),
                pairs().any(|(x, y)| specific(y, x)),
            );
            if ahead.0 != ahead.1 {
                return ahead.0;
            }
        }
        costs.0 < costs.1
            || costs.0 == costs.1 && {
                let pairs = || a.written.iter().zip(&b.written);
                pairs().any(|(x, y)| specific(x, y)) && !pairs().any(|(x, y)| specific(y, x))
            }
    }

    /// Whether a row is an `async` function type.
    fn is_async(&self, file: usize, row: usize) -> bool {
        let row = self.row((file, row));
        row[0] == "K" && row[3] == true || row[0] == "?" && self.is_async(file, number(&row[1]))
    }

    /// Whether an argument is a function or closure that has to be awaited.
    fn waits(&self, file: usize, row: usize) -> bool {
        let source = self.row((file, row));
        source[0] == "L" && source[4] == true
            || matches!(self.eval((file, row)), Val::Group(list)
                if list.iter().all(|c| self.def(c.def)["y"] == true))
    }

    /// Type of an argument while overloads are compared. Lambdas have no type yet.
    fn argument(&self, file: usize, row: usize) -> Ty {
        match self.row((file, row))[0] == "L" || self.implicit(file, row).is_some() {
            true => Ty::Unknown,
            false => self.ty(file, row),
        }
    }

    fn rate(&self, file: usize, row: usize, given: &Ty, parameter: &Ty) -> Fit {
        let source = self.row((file, row));
        if let Some(name) = self.implicit(file, row) {
            let ty = self.present(parameter).unwrap_or(parameter);
            let (found, open) = self.members(ty, name, false);
            return match ty {
                Ty::Unknown | Ty::Ext(_) => Fit::Maybe,
                _ if !found.is_empty() => Fit::Yes,
                _ if open || self.foreign(ty) => Fit::Maybe,
                _ => Fit::No,
            };
        }
        if source[0] == "lit" {
            return self.stands_for(text(&source[2]), given, parameter);
        }
        if source[0] == "A" {
            // `AddressOf` needs a delegate.
            return match parameter {
                _ if self.function(parameter).is_some() => Fit::Same,
                Ty::Own(n, _) if !matches!(self.types[*n].name, "Object" | "Delegate") => Fit::No,
                _ => Fit::Maybe,
            };
        }
        if source[0] != "L" {
            return self.fits(given, parameter);
        }
        let Some((types, result)) = self.function(parameter) else {
            return match parameter {
                Ty::Own(ty, _) if !self.types[*ty].opaque => Fit::No,
                Ty::Tuple(..) | Ty::Param(..) => Fit::No,
                _ => Fit::Maybe,
            };
        };
        let count = rows(&source[1]).count();
        let apart = matches!(&types[..], [Ty::Tuple(parts, _)] if parts.len() == count);
        if types.len() != count && !(apart && self.rules().labels()) {
            return Fit::No;
        }
        let asynchronous = source[4] == true && !self.rules().labels();
        let form = text(&source[3]);
        if self.is_void(&result) {
            return if form == "value" && !asynchronous {
                Fit::No
            } else {
                Fit::Yes
            };
        }
        if asynchronous {
            let task = match &result {
                Ty::Own(n, args) if matches!(self.types[*n].name, "Task" | "ValueTask") => {
                    Some(args.is_empty())
                }
                Ty::Own(..) => return Fit::No,
                _ => None,
            };
            return match (task, form) {
                (Some(true), "value") | (Some(false), "void") => Fit::No,
                (Some(true), _) | (_, "value") => Fit::Yes,
                _ => Fit::Maybe,
            };
        }
        if form == "void" {
            return Fit::No;
        }
        match self.ty(file, number(&source[2])) {
            Ty::Unknown => Fit::Maybe,
            // For Swift, `Void` can be a type argument.
            own if self.is_void(&own) && self.rules().labels() && result == Ty::Open => Fit::Yes,
            own if self.is_void(&own) => Fit::No,
            own => self.fits(&own, &result).min(Fit::Yes),
        }
    }

    /// Whether a literal can have this type.
    fn stands_for(&self, literal: &str, given: &Ty, wanted: &Ty) -> Fit {
        let wanted = self.present(wanted).unwrap_or(wanted);
        let fit = self.fits(given, wanted);
        let Ty::Own(n, _) = wanted else {
            return fit;
        };
        let name = self.types[*n].name;
        let number =
            name.contains("Int") || matches!(name, "Double" | "Float" | "CGFloat" | "Decimal");
        let usual = match literal {
            "Int" => number,
            "Double" => number && !name.contains("Int"),
            "String" => matches!(name, "Character" | "Substring" | "StaticString"),
            "Array" => matches!(name, "Set" | "ArraySlice" | "ContiguousArray" | "Data"),
            _ => false,
        };
        let protocol = match literal {
            "Int" => "ExpressibleByIntegerLiteral",
            "Double" => "ExpressibleByFloatLiteral",
            "Bool" => "ExpressibleByBooleanLiteral",
            "String" => "ExpressibleByStringLiteral",
            "Array" => "ExpressibleByArrayLiteral",
            "Dictionary" => "ExpressibleByDictionaryLiteral",
            _ => return fit,
        };
        // The parts of a collection literal convert one by one.
        if let (Fit::No, Ty::Own(a, x), Ty::Own(_, y)) = (fit, given, wanted) {
            let same = self.types[*a].name == name || usual;
            if same && matches!(literal, "Array" | "Dictionary") && x.len() == y.len() {
                let part = |(a, b): (&Ty, &Ty)| match a {
                    Ty::Own(n, _) if !b.eq(wanted) => self.stands_for(self.types[*n].name, a, b),
                    _ => self.fits(a, b),
                };
                return x.iter().zip(y).map(part).fold(Fit::Yes, Fit::min);
            }
        }
        match fit {
            Fit::No if usual && self.foreign(wanted) => Fit::Yes,
            Fit::No if self.arguments(wanted, &[protocol]).is_some() => Fit::Yes,
            _ => fit,
        }
    }

    fn fits(&self, given: &Ty, wanted: &Ty) -> Fit {
        if given == wanted && !matches!(given, Ty::Unknown) {
            return Fit::Same;
        }
        match (given, wanted) {
            (_, Ty::Open) => Fit::Yes,
            (Ty::Unknown, _) | (_, Ty::Unknown) => Fit::Maybe,
            _ if self.rules().basic() && self.apart(given, wanted) => Fit::No,
            (Ty::Null | Ty::Open, Ty::Param(..)) => Fit::Maybe,
            (Ty::Ext(_), Ty::Param(..)) => Fit::No,
            // An external value is not of a type from here.
            (Ty::Ext(_), Ty::Own(n, _))
                if self.rules().labels()
                    && matches!(self.types[*n].kind, "struct" | "enum")
                    && !self.foreign(wanted) =>
            {
                Fit::No
            }
            (Ty::Null, _) if self.present(wanted).is_some() => Fit::Yes,
            _ if self.rules().labels()
                && self.present(given).is_some()
                && self.present(wanted).is_none() =>
            {
                // Not every way to unwrap a value is known.
                let inner = self
                    .present(given)
                    .map_or(Fit::No, |t| self.fits(t, wanted));
                inner.min(Fit::Maybe)
            }
            (Ty::Null, Ty::Own(ty, _)) => match self.types[*ty].kind {
                "struct" | "enum" if !self.rules().basic() => Fit::No,
                _ => Fit::Yes,
            },
            _ if self.present(wanted).is_some() && self.present(given).is_none() => self
                .present(wanted)
                .map_or(Fit::No, |t| self.fits(given, t))
                .min(Fit::Yes),
            (Ty::Ext(a), Ty::Ext(b)) => {
                let last = |s: &str| s.rsplit('.').next().map(str::to_owned);
                if last(a) == last(b) {
                    Fit::Same
                } else {
                    Fit::Maybe
                }
            }
            (_, Ty::Own(ty, _)) if matches!(self.types[*ty].name, "object" | "Object" | "Any") => {
                Fit::Yes
            }
            (Ty::Fn(..), _) | (_, Ty::Fn(..)) => {
                match (self.function(given), self.function(wanted)) {
                    (Some(a), Some(b)) if a.0.len() == b.0.len() => {
                        let void = (self.is_void(&a.1), self.is_void(&b.1));
                        let known = a.1 != Ty::Unknown && b.1 != Ty::Unknown;
                        match self.rules().overloads() && known {
                            true if void.0 != void.1 => Fit::No,
                            true if !void.0 && !generic(&a.1) => {
                                self.fits(&a.1, &b.1).min(Fit::Yes)
                            }
                            _ => Fit::Yes,
                        }
                    }
                    (Some(_), Some(_)) => Fit::No,
                    _ if matches!((given, wanted), (Ty::Ext(_), _) | (_, Ty::Ext(_))) => Fit::Maybe,
                    _ => Fit::No,
                }
            }
            (Ty::Tuple(a, _), Ty::Tuple(b, _)) if a.len() == b.len() => a
                .iter()
                .zip(b)
                .map(|(a, b)| self.fits(a, b))
                .fold(Fit::Same, Fit::min),
            (Ty::Tuple(..), Ty::Own(..)) | (Ty::Own(..), Ty::Tuple(..)) => Fit::No,
            _ if self.widens(given, wanted) || self.views(given, wanted) => Fit::Yes,
            _ => {
                let (line, open) = self.line(given);
                for (ty, depth) in &line {
                    match (ty, wanted) {
                        (Ty::Own(a, x), Ty::Own(b, y)) if a == b => {
                            let clash = x.iter().zip(y).any(|(x, y)| {
                                let loose = |t: &Ty| {
                                    matches!(t, Ty::Param(..) | Ty::Unknown | Ty::Open | Ty::Ext(_))
                                };
                                let apart = match (x, y) {
                                    (Ty::Own(x, _), Ty::Own(y, _)) => x != y,
                                    _ => true,
                                };
                                // Value types do not vary.
                                let value = |t: &Ty| match t {
                                    Ty::Own(n, _) => {
                                        matches!(self.types[*n].kind, "struct" | "enum")
                                    }
                                    _ => false,
                                };
                                x != y && (self.present(x).is_some() != self.present(y).is_some())
                                    || !loose(x)
                                        && !loose(y)
                                        && x != y
                                        && (apart && (value(x) || value(y))
                                            || self.fits(x, y) == Fit::No)
                            });
                            return match (clash, depth) {
                                (true, _) => Fit::No,
                                (_, 0) => Fit::Same,
                                _ => Fit::Yes,
                            };
                        }
                        (Ty::Ext(a), Ty::Ext(b)) if a == b => return Fit::Yes,
                        _ => {}
                    }
                }
                let converts = |ty: &Ty| match ty {
                    Ty::Own(n, _) => self.types[*n].members.contains_key("implicit"),
                    _ => false,
                };
                if open || matches!(wanted, Ty::Ext(_)) || converts(wanted) || converts(given) {
                    Fit::Maybe
                } else {
                    Fit::No
                }
            }
        }
    }

    // Sites

    /// The declaration that a site refers to.
    fn target(&self, id: Id) -> Option<Id> {
        let row = self.row(id);
        if row[0] == "C" {
            let value = self.eval((id.0, number(&row[1])));
            if let Val::Group(list) = &value {
                return self.pick(id, row, list).map(|c| c.def);
            }
            return self.single(id.0, value);
        }
        if row[0] == "V" || row[0] == "A" {
            return match self.eval((id.0, number(&row[1]))) {
                Val::Group(list) if row[0] == "A" => {
                    self.delegated(&list, &self.ty(id.0, number(&row[2])))
                }
                Val::Group(list) if self.functions(&list) => {
                    self.pick(id, row, &list).map(|c| c.def)
                }
                value => self.single(id.0, value),
            };
        }
        if row[0] == "T" {
            let scope = row[1].as_u64().map(|d| d as usize);
            let args = vec![Ty::Unknown; rows(&row[3]).count()];
            return self.single(id.0, self.named(id.0, scope, text(&row[2]), args));
        }
        self.single(id.0, self.eval(id))
    }

    fn single(&self, file: usize, value: Val) -> Option<Id> {
        match value {
            Val::Type(Ty::Own(ty, _)) => self.part(file, ty),
            Val::Space(name) => match self.spaces.get(&name).map(Vec::as_slice) {
                Some([only]) => Some(*only),
                _ => None,
            },
            Val::Group(list) => self.plain(&list).map(|c| c.def),
            _ => None,
        }
    }

    pub fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let file = *self.paths.get(path)?;
        let id = self.target((file, site["row"].as_u64()? as usize))?;
        let node = self.node(id)?;
        let kind = node["kind"].as_str()?;
        if kind == "namespace" && site["referenceKind"] != "imports" {
            return None;
        }
        let name = site["referenceName"].as_str()?;
        let hit = |strategy, confidence| {
            Some(Hit {
                node,
                strategy,
                confidence,
            })
        };
        if site["referenceKind"] == "function_ref" {
            return matches!(kind, "function" | "method")
                .then(|| hit("function-ref", 0.95))
                .flatten();
        }
        if name.contains('.') {
            let owner = name.rsplit_once('.').map_or("", |(owner, _)| owner);
            // The reference tells `Type.member` from `value.member` by their spelling.
            return match owner.starts_with(char::is_uppercase) || kind != "method" {
                true => hit("qualified-name", 0.85),
                false => hit("instance-method", 0.8),
            };
        }
        let twin = |n: &Value| n["name"] == node["name"] && crate::resolve::server::twin(n);
        let file = node["filePath"].as_str().and_then(|path| files.get(path));
        if self.rules().labels() && is_type(kind) && file.is_some_and(|f| nodes(f).any(twin)) {
            // Below the confidence of the view or controller of a framework.
            return hit("exact-match", 0.8);
        }
        // Ranking supplies the metadata of the reference when both agree.
        let language = node["language"].as_str()?;
        if let Some((best, confidence)) = ranked(names, files, path, language, site, name) {
            if best["id"] == node["id"] {
                return hit("exact-match", confidence);
            }
        }
        match node["filePath"] == path {
            true => hit("exact-match", 0.9),
            false => Some(Hit::imported(node)),
        }
    }
}

/// Name of the graph node of a declaration.
fn spelling(def: &Value) -> &str {
    def["i"].as_str().unwrap_or(text(&def["n"]))
}

fn info_index(index: &Index<'_>, id: Id, fallback: usize) -> usize {
    index.type_at(id).unwrap_or(fallback)
}

pub(in crate::resolve) fn has_receiver(def: &Value) -> bool {
    def["a"][0][2].as_u64().unwrap_or_default() & RECEIVER != 0
}

/// Element type of a variadic parameter, unless the argument is the whole list.
fn spread(parameter: &Value, ty: Ty, given: &Ty) -> Ty {
    if parameter[2].as_u64().unwrap_or_default() & VARIADIC == 0 {
        return ty;
    }
    match &ty {
        Ty::Own(number, args) if args.len() == 1 => {
            let whole = matches!(given, Ty::Own(n, _) if n == number);
            if whole {
                ty
            } else {
                args[0].clone()
            }
        }
        _ => ty,
    }
}

fn map(ty: Ty, change: &impl Fn(Ty) -> Ty) -> Ty {
    let all = |types: Vec<Ty>| types.into_iter().map(|t| map(t, change)).collect();
    change(match ty {
        Ty::Own(id, args) => Ty::Own(id, all(args)),
        Ty::Tuple(types, names) => Ty::Tuple(all(types), names),
        Ty::Fn(types, result) => Ty::Fn(all(types), Box::new(map(*result, change))),
        other => other,
    })
}

fn apply(ty: Ty, bind: &Binding) -> Ty {
    if bind.is_empty() || !generic(&ty) {
        return ty;
    }
    map(ty, &|ty| match &ty {
        Ty::Param(id, name) => {
            let bound = bind.iter().find(|(i, n, _)| i == id && n == name);
            bound.map_or(ty, |(_, _, value)| value.clone())
        }
        _ => ty,
    })
}

fn some(ty: &Ty, test: &impl Fn(&Ty) -> bool) -> bool {
    test(ty)
        || match ty {
            Ty::Own(_, types) | Ty::Tuple(types, _) => types.iter().any(|t| some(t, test)),
            Ty::Fn(types, result) => types.iter().any(|t| some(t, test)) || some(result, test),
            _ => false,
        }
}

/// Type parameters of a declaration that nothing has bound accept any type.
fn open(ty: Ty, own: Id) -> Ty {
    map(ty, &|ty| match ty {
        Ty::Param(id, _) if id == own => Ty::Open,
        other => other,
    })
}

fn generic(ty: &Ty) -> bool {
    some(ty, &|t| matches!(t, Ty::Param(..)))
}

/// Whether `a` names a type where `b` has a type parameter.
fn specific(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Param(..), _) => false,
        (_, Ty::Param(..)) => true,
        (Ty::Own(_, a), Ty::Own(_, b)) | (Ty::Tuple(a, _), Ty::Tuple(b, _)) => {
            a.iter().zip(b).any(|(a, b)| specific(a, b))
        }
        (Ty::Fn(_, a), Ty::Fn(_, b)) => specific(a, b),
        _ => false,
    }
}

fn mentions(ty: &Ty, def: Id) -> bool {
    some(ty, &|t| matches!(t, Ty::Param(id, _) if *id == def))
}

#[cfg(test)]
mod tests;
