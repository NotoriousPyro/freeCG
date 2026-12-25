// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Go names, types and method calls, resolved the way the compiler scopes them.
//!
//! `facts` reads each file once and stores declarations and typed expressions.
//! `Index` joins the files into packages and answers what an expression denotes.
//! Whatever the facts leave open stays unresolved: variants for several build
//! targets, values of unknown type and names from outside the snapshot.

use super::{nodes, ranking, Files, Hit, Names, Resolver};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub(in crate::resolve) mod face;
mod facts;
mod modules;
pub(crate) use facts::annotate;

/// Limits nested evaluation, which uses the stack.
const MAX_NESTING: usize = 96;
/// Limits embedded types.
const MAX_DEPTH: usize = 8;

/// (file, row) in one of the tables of `file["go"]`.
type Id = (usize, usize);

/// Values of type parameters.
type Binding = Vec<(Id, Ty)>;

/// Pointers are transparent.
#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    /// Declared in the snapshot.
    Named(Id, Vec<Ty>),
    /// Import path and name of a type from elsewhere.
    Ext(String, Vec<Ty>),
    Basic(&'static str),
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Chan(Box<Ty>),
    /// Parameters, results and whether the last parameter is variadic.
    Fn(Vec<Ty>, Vec<Ty>, bool),
    /// Struct or interface written in place.
    Body(Id, Binding),
    Param(Id),
    Tuple(Vec<Ty>),
}

/// What an expression denotes.
#[derive(Clone, Debug)]
enum Res {
    Unknown,
    Package(usize),
    External(String),
    Type(Ty),
    /// A function or method, with the values of its type parameters.
    Func(Id, Binding),
    /// Position of an interface method in its file, and its type.
    Required(usize, (u64, u64), Ty),
    Var(Id),
    Value(Ty),
    Builtin(&'static str),
}

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    package: usize,
    test: bool,
    /// Left out unless the build sets a custom tag.
    off: bool,
    /// File name suffix and build constraint.
    build: (String, &'a str),
    nodes: HashMap<(u64, u64), Vec<&'a Value>>,
    imports: HashMap<&'a str, Res>,
    /// Paths of dot imports.
    dots: Vec<Res>,
}

impl File<'_> {
    /// The operating system in the file name.
    fn system(&self) -> Option<&str> {
        let first = self.build.0.split('_').next()?;
        SYSTEMS.contains(&first).then_some(first)
    }
}

#[derive(Default)]
struct Package<'a> {
    name: &'a str,
    decls: HashMap<&'a str, Vec<Id>>,
    methods: HashMap<(&'a str, &'a str), Vec<Id>>,
}

/// What the project declares.
pub(super) struct Tables<'s, 'a> {
    /// Nodes by name, for the ranking of the reference resolver.
    names: &'s Names<'a>,
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    packages: Vec<Package<'a>>,
    /// Names of the packages that import paths lead to, without the standard library.
    pub(super) imported: HashMap<String, String>,
    /// Tells apart where modules live, which the code of all files decides.
    pub(super) modules: u64,
}

/// What one thread found out.
#[derive(Default)]
pub(super) struct State {
    known: RefCell<HashMap<Id, Res>>,
    /// Answers that hold only for the evaluation in progress.
    draft: RefCell<HashMap<Id, Res>>,
    active: RefCell<HashSet<Id>>,
    nesting: Cell<usize>,
    /// Set when a limit or cycle cut an evaluation short.
    cut: Cell<bool>,
}

pub(super) type Index<'s, 'a> = Resolver<Tables<'s, 'a>, State>;

impl super::State for State {
    type Kept = ();
    fn kept(self) {}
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

fn exported(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

const SYSTEMS: &[&str] = &[
    "aix",
    "android",
    "darwin",
    "dragonfly",
    "freebsd",
    "illumos",
    "ios",
    "js",
    "linux",
    "netbsd",
    "openbsd",
    "plan9",
    "solaris",
    "wasip1",
    "windows",
];
const MACHINES: &[&str] = &[
    "386", "amd64", "arm", "arm64", "loong64", "mips", "mips64", "mips64le", "mipsle", "ppc64",
    "ppc64le", "riscv64", "s390x", "wasm",
];

/// The operating system and architecture in a file name.
fn target(path: &str) -> String {
    let stem = path.trim_end_matches(".go").trim_end_matches("_test");
    let mut parts = stem.rsplit('_');
    let last = parts.next().unwrap_or_default();
    let before = parts.next().unwrap_or_default();
    if MACHINES.contains(&last) && SYSTEMS.contains(&before) {
        format!("{before}_{last}")
    } else if stem.contains('_') && (MACHINES.contains(&last) || SYSTEMS.contains(&last)) {
        last.to_owned()
    } else {
        String::new()
    }
}

/// Whether a build constraint is false without custom tags, on every platform
/// or on one operating system.
fn excluded(constraint: &str, system: Option<&str>) -> bool {
    let mut parser = Constraint {
        rest: constraint,
        system,
    };
    !constraint.is_empty() && !parser.any().0
}

struct Constraint<'s> {
    rest: &'s str,
    system: Option<&'s str>,
}

/// Terms return whether they can be true and whether they can be false.
impl Constraint<'_> {
    fn take(&mut self, token: &str) -> bool {
        let next = self.rest.trim_start().strip_prefix(token);
        self.rest = next.unwrap_or(self.rest);
        next.is_some()
    }

    fn any(&mut self) -> (bool, bool) {
        let mut found = self.all();
        while self.take("||") {
            let other = self.all();
            found = (found.0 || other.0, found.1 && other.1);
        }
        found
    }

    fn all(&mut self) -> (bool, bool) {
        let mut found = self.one();
        while self.take("&&") {
            let other = self.one();
            found = (found.0 && other.0, found.1 || other.1);
        }
        found
    }

    fn one(&mut self) -> (bool, bool) {
        if self.take("!") {
            let (yes, no) = self.one();
            return (no, yes);
        }
        if self.take("(") {
            let found = self.any();
            self.take(")");
            return found;
        }
        let rest = self.rest.trim_start();
        let end = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')));
        let (tag, rest) = rest.split_at(end.unwrap_or(rest.len()));
        self.rest = rest;
        if let Some(system) = self.system {
            let unix = !matches!(system, "windows" | "plan9" | "js" | "wasip1");
            if tag == "unix" || SYSTEMS.contains(&tag) {
                let yes = tag == system || tag == "unix" && unix;
                return (yes, !yes);
            }
        }
        // Any toolchain has the oldest releases.
        if let Some(release) = tag.strip_prefix("go1.") {
            return (true, release.parse::<u32>().is_ok_and(|n| n > 21));
        }
        let platform = SYSTEMS.contains(&tag)
            || MACHINES.contains(&tag)
            || matches!(tag, "unix" | "cgo" | "gc" | "gccgo" | "race");
        (platform, true)
    }
}

fn builtin(name: &str) -> Res {
    const FUNCTIONS: &[&str] = &[
        "append", "cap", "clear", "close", "complex", "copy", "delete", "imag", "len", "make",
        "max", "min", "new", "panic", "print", "println", "real", "recover",
    ];
    const TYPES: &[&str] = &[
        "any",
        "bool",
        "byte",
        "comparable",
        "complex128",
        "complex64",
        "error",
        "float32",
        "float64",
        "int",
        "int16",
        "int32",
        "int64",
        "int8",
        "rune",
        "string",
        "uint",
        "uint16",
        "uint32",
        "uint64",
        "uint8",
        "uintptr",
    ];
    let find = |list: &[&'static str]| list.iter().find(|n| **n == name).copied();
    if let Some(name) = find(FUNCTIONS) {
        Res::Builtin(name)
    } else {
        find(TYPES).map_or(Res::Unknown, |name| Res::Type(Ty::Basic(name)))
    }
}

fn apply(binding: &Binding, ty: Ty) -> Ty {
    if binding.is_empty() {
        return ty;
    }
    let one = |t: Box<Ty>| Box::new(apply(binding, *t));
    let all = |list: Vec<Ty>| list.into_iter().map(|t| apply(binding, t)).collect();
    match ty {
        Ty::Param(id) => binding
            .iter()
            .find(|(own, _)| *own == id)
            .map_or(ty, |(_, ty)| ty.clone()),
        Ty::Named(id, arguments) => Ty::Named(id, all(arguments)),
        Ty::Ext(name, arguments) => Ty::Ext(name, all(arguments)),
        Ty::List(t) => Ty::List(one(t)),
        Ty::Map(k, v) => Ty::Map(one(k), one(v)),
        Ty::Chan(t) => Ty::Chan(one(t)),
        Ty::Fn(parameters, results, variadic) => Ty::Fn(all(parameters), all(results), variadic),
        Ty::Tuple(list) => Ty::Tuple(all(list)),
        Ty::Body(id, mut own) => {
            for (_, ty) in &mut own {
                *ty = apply(binding, std::mem::replace(ty, Ty::Unknown));
            }
            own.extend(binding.iter().cloned());
            Ty::Body(id, own)
        }
        Ty::Unknown | Ty::Basic(_) => ty,
    }
}

/// Bind the parameters in `own` that `ty` determines. The first use wins.
fn unify(own: &Ty, ty: &Ty, binding: &mut Binding) {
    let all = |own: &[Ty], ty: &[Ty], binding: &mut Binding| {
        own.iter().zip(ty).for_each(|(a, b)| unify(a, b, binding));
    };
    match (own, ty) {
        (_, Ty::Unknown) => {}
        (Ty::Param(id), _) => {
            if let Some(slot) = binding.iter_mut().find(|(own, _)| own == id) {
                if slot.1 == Ty::Unknown {
                    slot.1 = ty.clone();
                }
            }
        }
        (Ty::Named(a, x), Ty::Named(b, y)) if a == b => all(x, y, binding),
        (Ty::Ext(a, x), Ty::Ext(b, y)) if a == b => all(x, y, binding),
        (Ty::List(a), Ty::List(b)) | (Ty::Chan(a), Ty::Chan(b)) => unify(a, b, binding),
        (Ty::Map(a, b), Ty::Map(c, d)) => {
            unify(a, c, binding);
            unify(b, d, binding);
        }
        (Ty::Fn(a, b, _), Ty::Fn(c, d, _)) => {
            all(a, c, binding);
            all(b, d, binding);
        }
        _ => {}
    }
}

/// Declarations of all Go files by name.
pub(super) fn names(files: &Files) -> Names<'_> {
    if !files.keys().any(|p| p.ends_with(".go")) {
        return Names::default();
    }
    Names::of(files, |n| {
        n["kind"] != "import" && n["filePath"].as_str().is_some_and(|p| p.ends_with(".go"))
    })
}

impl<'s, 'a> Index<'s, 'a> {
    pub(super) fn new(files: &'a Files, names: &'s Names<'a>) -> Self {
        let mut index = Self::over(Arc::new(Tables {
            names,
            files: Vec::new(),
            paths: HashMap::new(),
            packages: Vec::new(),
            imported: HashMap::new(),
            modules: 0,
        }));
        let mut packages: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for (path, file) in files.iter().filter(|(p, _)| p.ends_with(".go")) {
            let facts = &file["go"];
            let Some(name) = facts["package"].as_str() else {
                continue;
            };
            let next = index.packages.len();
            let package = *packages.entry((directory(path), name)).or_insert(next);
            if package == next {
                index.packages.push(Package {
                    name,
                    ..Package::default()
                });
            }
            let number = index.files.len();
            for (row, def) in rows(&facts["defs"]).enumerate() {
                let own = &mut index.packages[package];
                let name = text(&def["n"]);
                let list = match def["on"].as_str() {
                    Some(on) => own.methods.entry((on, name)).or_default(),
                    // These two cannot be named.
                    None if matches!(name, "init" | "_") => continue,
                    None => own.decls.entry(name).or_default(),
                };
                list.push((number, row));
            }
            let mut places: HashMap<_, Vec<_>> = HashMap::new();
            for node in nodes(file).filter(|n| n["kind"] != "import" && n["kind"] != "file") {
                if let (Some(line), Some(column)) =
                    (node["startLine"].as_u64(), node["startColumn"].as_u64())
                {
                    places.entry((line, column)).or_default().push(node);
                }
            }
            index.paths.insert(path, number);
            index.files.push(File {
                path,
                facts,
                package,
                test: path.ends_with("_test.go"),
                off: excluded(text(&facts["build"]), None),
                build: (target(path), text(&facts["build"])),
                nodes: places,
                imports: HashMap::new(),
                dots: Vec::new(),
            });
        }
        index.import(&packages);
        index
    }

    // Names

    fn row(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["rows"][row]
    }

    fn def(&self, (file, row): Id) -> &'a Value {
        let facts = self.files[file].facts;
        &facts["defs"][row]
    }

    /// The declaration that a file sees, and whether it is the only candidate.
    /// Variants for other build targets share a name.
    fn pick(&self, from: usize, list: Option<&Vec<Id>>) -> Option<(Id, bool)> {
        let own = &self.files[from];
        let mut seen: Vec<_> = list?.to_vec();
        seen.retain(|(file, _)| {
            let other = &self.files[*file];
            !other.test || own.test && directory(own.path) == directory(other.path)
        });
        if !own.off && seen.iter().any(|(file, _)| !self.files[*file].off) {
            seen.retain(|(file, _)| !self.files[*file].off);
        }
        if let Some(system) = own.system().filter(|_| seen.len() > 1) {
            seen.retain(|(file, _)| {
                let other = &self.files[*file];
                other.system().is_none_or(|own| own == system)
                    && !excluded(other.build.1, Some(system))
            });
        }
        if seen.len() > 1 {
            for same in [
                seen.iter().filter(|(f, _)| *f == from).collect::<Vec<_>>(),
                seen.iter()
                    .filter(|(f, _)| self.files[*f].build == own.build)
                    .collect(),
            ] {
                if let [only] = same[..] {
                    return Some((*only, true));
                }
            }
        }
        seen.first().map(|id| (*id, seen.len() == 1))
    }

    fn declared(&self, (id, sure): (Id, bool)) -> Res {
        let def = self.def(id);
        match text(&def["k"]) {
            // Variants of a function agree on its type, others need not.
            "v" if !sure => Res::Unknown,
            "t" if !sure && def["alias"] == true => Res::Unknown,
            "f" => Res::Func(id, self.open(id)),
            "t" => Res::Type(self.declared_type(id)),
            "v" => Res::Var(id),
            _ => Res::Unknown,
        }
    }

    fn declared_type(&self, id: Id) -> Ty {
        let def = self.def(id);
        if def["alias"] == true && rows(&def["g"]).next().is_none() {
            return self.ty((id.0, number(&def["r"])));
        }
        let unknown = rows(&def["g"]).map(|_| Ty::Unknown).collect();
        Ty::Named(id, unknown)
    }

    /// Type parameters without values.
    fn open(&self, id: Id) -> Binding {
        rows(&self.def(id)["g"])
            .map(|row| ((id.0, number(row)), Ty::Unknown))
            .collect()
    }

    fn member(&self, from: usize, package: usize, name: &str) -> Option<(Id, bool)> {
        self.pick(from, self.packages[package].decls.get(name))
    }

    /// Declaration of a name that no function binds.
    fn global(&self, file: usize, name: &str) -> Option<(Id, bool)> {
        let own = &self.files[file];
        self.member(file, own.package, name).or_else(|| {
            own.dots.iter().find_map(|dot| match dot {
                Res::Package(package) if exported(name) => self.member(file, *package, name),
                _ => None,
            })
        })
    }

    // Evaluation

    fn eval(&self, id: Id) -> Res {
        if id.1 == 0 {
            return Res::Unknown;
        }
        let depth = self.state.nesting.get();
        if depth == 0 {
            self.state.cut.set(false);
            self.state.draft.borrow_mut().clear();
        }
        for known in [&self.state.known, &self.state.draft] {
            if let Some(found) = known.borrow().get(&id) {
                return found.clone();
            }
        }
        if depth >= MAX_NESTING {
            self.ordered.set(true);
        }
        if depth >= MAX_NESTING || !self.state.active.borrow_mut().insert(id) {
            self.state.cut.set(true);
            return Res::Unknown;
        }
        self.state.nesting.set(depth + 1);
        let found = self.compute(id);
        self.state.nesting.set(depth);
        self.state.active.borrow_mut().remove(&id);
        // A shortened answer depends on where evaluation began.
        let known = if self.state.cut.get() {
            &self.state.draft
        } else {
            &self.state.known
        };
        known.borrow_mut().insert(id, found.clone());
        found
    }

    fn compute(&self, (file, at): Id) -> Res {
        let row = self.row((file, at));
        let id = |value: &Value| (file, number(value));
        let types = |value: &Value| rows(value).map(|r| self.ty(id(r))).collect::<Vec<_>>();
        match text(&row[0]) {
            "N" => {
                let name = text(&row[1]);
                if let Some(import) = self.files[file].imports.get(name) {
                    return import.clone();
                }
                if let Some(found) = self.global(file, name) {
                    return self.declared(found);
                }
                if self.files[file]
                    .dots
                    .iter()
                    .any(|d| matches!(d, Res::External(_)))
                {
                    return Res::Unknown;
                }
                builtin(name)
            }
            "S" => self.select(file, self.eval(id(&row[1])), text(&row[2])),
            "V" => match self.eval(id(&row[1])) {
                Res::Type(ty) => Res::Value(ty),
                _ => Res::Unknown,
            },
            "=" => Res::Value(self.value(&self.eval(id(&row[1])))),
            // A type declared in a function has no node. Its methods are gone too.
            "L" => match self.ty(id(&row[1])) {
                Ty::Unknown => Res::Unknown,
                ty if row[2] == true => Res::Type(ty),
                ty => Res::Type(self.structure(ty)),
            },
            "B" => Res::Value(Ty::Basic(if row[1] == "string" { "string" } else { "int" })),
            "C" => self.call(file, row),
            "I" => {
                let base = self.eval(id(&row[1]));
                match base {
                    Res::Type(Ty::Named(id, _)) => Res::Type(Ty::Named(id, types(&row[2]))),
                    Res::Type(Ty::Ext(name, _)) => Res::Type(Ty::Ext(name, types(&row[2]))),
                    Res::External(name) => Res::Type(Ty::Ext(name, types(&row[2]))),
                    Res::Func(id, mut binding) if !binding.is_empty() => {
                        for (slot, ty) in binding.iter_mut().zip(types(&row[2])) {
                            slot.1 = ty;
                        }
                        Res::Func(id, binding)
                    }
                    Res::Type(_) => Res::Unknown,
                    _ => match self.structure(self.value(&base)) {
                        Ty::List(ty) | Ty::Map(_, ty) => Res::Value(*ty),
                        Ty::Basic("string") => Res::Value(Ty::Basic("byte")),
                        _ => Res::Unknown,
                    },
                }
            }
            op @ ("key" | "each") => {
                let first = op == "key";
                match self.structure(self.value(&self.eval(id(&row[1])))) {
                    Ty::List(_) if first => Res::Value(Ty::Basic("int")),
                    Ty::List(ty) => Res::Value(*ty),
                    Ty::Map(key, value) => Res::Value(if first { *key } else { *value }),
                    Ty::Chan(ty) if first => Res::Value(*ty),
                    Ty::Basic("string") if !first => Res::Value(Ty::Basic("rune")),
                    Ty::Basic(_) if first => Res::Value(Ty::Basic("int")),
                    // An iterator passes its elements to a function.
                    Ty::Fn(parameters, _, _) => match parameters.first() {
                        Some(Ty::Fn(items, _, _)) => items
                            .get(usize::from(!first))
                            .map_or(Res::Unknown, |ty| Res::Value(ty.clone())),
                        _ => Res::Unknown,
                    },
                    _ => Res::Unknown,
                }
            }
            "<-" => match self.structure(self.value(&self.eval(id(&row[1])))) {
                Ty::Chan(ty) => Res::Value(*ty),
                _ => Res::Unknown,
            },
            "#" => match self.value(&self.eval(id(&row[1]))) {
                Ty::Tuple(mut list) if list.len() > number(&row[2]) => {
                    Res::Value(list.swap_remove(number(&row[2])))
                }
                _ => Res::Unknown,
            },
            "[]" => Res::Type(Ty::List(Box::new(self.ty(id(&row[1]))))),
            "map" => Res::Type(Ty::Map(
                Box::new(self.ty(id(&row[1]))),
                Box::new(self.ty(id(&row[2]))),
            )),
            "chan" => Res::Type(Ty::Chan(Box::new(self.ty(id(&row[1]))))),
            "fn" => Res::Type(Ty::Fn(types(&row[1]), types(&row[2]), row[3] == true)),
            "st" | "if" => Res::Type(Ty::Body((file, at), Vec::new())),
            "P" => Res::Type(Ty::Param((file, at))),
            _ => Res::Unknown,
        }
    }

    /// Type that a row names.
    fn ty(&self, id: Id) -> Ty {
        match self.eval(id) {
            Res::Type(ty) => ty,
            Res::External(name) => Ty::Ext(name, Vec::new()),
            _ => Ty::Unknown,
        }
    }

    /// Type of the value that a result stands for.
    fn value(&self, res: &Res) -> Ty {
        // Variables that stand for each other are an error in Go, but source
        // that is being written can hold them.
        let mut seen: HashSet<Id> = HashSet::new();
        let mut end;
        let mut res = res;
        while let Res::Var(id) = res {
            if !seen.insert(*id) {
                return Ty::Unknown;
            }
            end = self.eval((id.0, number(&self.def(*id)["r"])));
            res = &end;
        }
        match res {
            Res::Value(ty) | Res::Required(_, _, ty) => ty.clone(),
            Res::Func(id, binding) => apply(binding, self.ty((id.0, number(&self.def(*id)["r"])))),
            _ => Ty::Unknown,
        }
    }

    /// Follow declared types to a type without a name.
    fn structure(&self, mut ty: Ty) -> Ty {
        for _ in 0..MAX_DEPTH {
            let Ty::Named(id, arguments) = ty else {
                return ty;
            };
            let def = self.def(id);
            let binding: Binding = rows(&def["g"])
                .map(|row| (id.0, number(row)))
                .zip(arguments)
                .collect();
            ty = apply(&binding, self.ty((id.0, number(&def["r"]))));
        }
        Ty::Unknown
    }

    fn call(&self, file: usize, row: &Value) -> Res {
        let argument = |at: usize| (file, number(&row[2][at]));
        let ty = match self.eval((file, number(&row[1]))) {
            // A conversion.
            Res::Type(Ty::Ext(name, mut types))
                if matches!(name.as_str(), "reflect.TypeAssert" | "errors.AsType")
                    && types.len() == 1 =>
            {
                types.push(Ty::Basic("bool"));
                return Res::Value(Ty::Tuple(types));
            }
            Res::Type(ty) => return Res::Value(ty),
            Res::Builtin("new" | "make") => {
                return match self.eval(argument(0)) {
                    Res::Type(ty) => Res::Value(ty),
                    Res::External(name) => Res::Value(Ty::Ext(name, Vec::new())),
                    _ => Res::Unknown,
                }
            }
            Res::Builtin("append" | "min" | "max") => {
                return Res::Value(self.value(&self.eval(argument(0))))
            }
            Res::Builtin("len" | "cap" | "copy") => return Res::Value(Ty::Basic("int")),
            Res::External(name) => return self.library(&name, file, row),
            Res::Func(id, mut binding) => {
                let own = self.ty((id.0, number(&self.def(id)["r"])));
                if let Ty::Fn(parameters, _, variadic) = &own {
                    if binding.iter().any(|(_, ty)| *ty == Ty::Unknown) {
                        let last = parameters.len().saturating_sub(1);
                        for at in 0..rows(&row[2]).count() {
                            let given = self.value(&self.eval(argument(at)));
                            let wanted = parameters.get(at.min(last));
                            match wanted {
                                Some(Ty::List(one))
                                    if *variadic && at >= last && !matches!(given, Ty::List(_)) =>
                                {
                                    unify(one, &given, &mut binding)
                                }
                                Some(wanted) => unify(wanted, &given, &mut binding),
                                None => {}
                            }
                        }
                    }
                }
                apply(&binding, own)
            }
            other => self.structure(self.value(&other)),
        };
        match ty {
            Ty::Fn(_, mut results, _) if results.len() == 1 => {
                Res::Value(results.pop().unwrap_or(Ty::Unknown))
            }
            Ty::Fn(_, results, _) => Res::Value(Ty::Tuple(results)),
            _ => Res::Unknown,
        }
    }

    /// Generic library functions that return what they are given.
    fn library(&self, name: &str, file: usize, row: &Value) -> Res {
        let first = || self.value(&self.eval((file, number(&row[2][0]))));
        match name {
            "slices.Clone" | "slices.Compact" | "slices.Delete" | "slices.DeleteFunc"
            | "slices.Insert" | "slices.Grow" | "slices.Clip" | "slices.Concat" | "maps.Clone"
            | "sync.OnceValue" | "sync.OnceValues" => Res::Value(first()),
            "slices.Max" | "slices.Min" | "slices.MaxFunc" | "slices.MinFunc" => {
                match self.structure(first()) {
                    Ty::List(ty) => Res::Value(*ty),
                    _ => Res::Unknown,
                }
            }
            "maps.Keys" | "maps.Values" | "slices.Values" => {
                let item = match self.structure(first()) {
                    Ty::Map(key, _) if name == "maps.Keys" => *key,
                    Ty::Map(_, ty) | Ty::List(ty) => *ty,
                    _ => return Res::Unknown,
                };
                let each = Ty::Fn(vec![item], Vec::new(), false);
                Res::Value(Ty::Fn(vec![each], Vec::new(), false))
            }
            "slices.Collect" | "slices.Sorted" => match self.structure(first()) {
                Ty::Fn(parameters, _, _) => match parameters.into_iter().next() {
                    Some(Ty::Fn(mut items, _, _)) if items.len() == 1 => {
                        Res::Value(Ty::List(Box::new(items.remove(0))))
                    }
                    _ => Res::Unknown,
                },
                _ => Res::Unknown,
            },
            _ => Res::Unknown,
        }
    }

    // Members

    fn select(&self, file: usize, owner: Res, name: &str) -> Res {
        match owner {
            Res::Package(package) => match self.member(file, package, name) {
                Some(found) if exported(name) => self.declared(found),
                _ => Res::Unknown,
            },
            Res::External(path) => Res::External(format!("{path}.{name}")),
            // `T.Method` takes its receiver as an argument.
            Res::Type(ty) => match self.lookup(ty, name) {
                found @ Res::Func(..) => found,
                Res::Required(file, at, _) => Res::Required(file, at, Ty::Unknown),
                _ => Res::Unknown,
            },
            Res::Builtin(_) | Res::Unknown => Res::Unknown,
            other => self.lookup(self.value(&other), name),
        }
    }

    /// Field or method of a type. The shallowest embedded type wins.
    fn lookup(&self, ty: Ty, name: &str) -> Res {
        let mut level = vec![ty];
        let mut seen: HashSet<Id> = HashSet::new();
        for _ in 0..MAX_DEPTH {
            let (mut found, mut next, mut hidden) = (Vec::new(), Vec::new(), false);
            while let Some(ty) = level.pop() {
                if let Ty::Named(id, arguments) = &ty {
                    if !seen.insert(*id) {
                        continue;
                    }
                    if let Some(method) = self.method(*id, arguments, name) {
                        found.push(method);
                        continue;
                    }
                }
                match self.structure(ty) {
                    Ty::Body(id, binding) => {
                        let row = self.row(id);
                        let part = |value: &Value| apply(&binding, self.ty((id.0, number(value))));
                        if row[0] == "if" {
                            if let Some(own) = row[1].get(name) {
                                let place =
                                    (own[0].as_u64().unwrap_or(0), own[1].as_u64().unwrap_or(0));
                                found.push(Res::Required(id.0, place, part(&own[2])));
                                continue;
                            }
                            // Embedding an interface adds its methods here.
                            level.extend(rows(&row[2]).map(part));
                            continue;
                        }
                        if let Some(field) = row[1].get(name) {
                            found.push(Res::Value(part(field)));
                            continue;
                        }
                        for own in rows(&row[2]) {
                            let ty = part(&own[1]);
                            if own[0] == name {
                                found.push(Res::Value(ty));
                            } else {
                                next.push(ty);
                            }
                        }
                    }
                    Ty::Param(id) => level.push(self.constraint(id)),
                    Ty::Unknown => hidden = true,
                    Ty::Ext(own, arguments) => match (own.as_str(), name) {
                        ("sync/atomic.Pointer", "Load" | "Swap") => {
                            let ty = arguments.into_iter().next().unwrap_or(Ty::Unknown);
                            found.push(Res::Value(Ty::Fn(Vec::new(), vec![ty], false)));
                        }
                        ("sync.Mutex" | "sync.RWMutex", _)
                            if !matches!(
                                name,
                                "Lock"
                                    | "Unlock"
                                    | "TryLock"
                                    | "RLock"
                                    | "RUnlock"
                                    | "TryRLock"
                                    | "RLocker"
                            ) => {}
                        _ => hidden = true,
                    },
                    _ => {}
                }
            }
            // Several interfaces can require one method.
            if found.iter().all(|r| matches!(r, Res::Required(..))) {
                found.truncate(1);
            }
            match found.len() {
                1 => return found.remove(0),
                // A type from elsewhere can have the name too.
                0 if !hidden && !next.is_empty() => level = next,
                _ => return Res::Unknown,
            }
        }
        Res::Unknown
    }

    /// A receiver names the parameters of its type again, without constraints.
    fn constraint(&self, (file, at): Id) -> Ty {
        let row = number(&self.row((file, at))[3]);
        if row != 0 {
            return self.ty((file, row));
        }
        let own = &self.files[file];
        let mut methods = rows(&own.facts["defs"]).filter(|d| d["on"].is_string());
        let Some(method) = methods.find(|d| rows(&d["g"]).any(|r| number(r) == at)) else {
            return Ty::Unknown;
        };
        let list = self.packages[own.package].decls.get(text(&method["on"]));
        let Some((ty, true)) = self.pick(file, list) else {
            return Ty::Unknown;
        };
        let theirs = rows(&self.def(ty)["g"]).map(|row| (ty.0, number(row)));
        let ours = rows(&method["g"]).map(|row| Ty::Param((file, number(row))));
        let binding: Binding = theirs.zip(ours).collect();
        let same = binding.iter().find(|(_, ty)| *ty == Ty::Param((file, at)));
        same.map_or(Ty::Unknown, |((file, at), _)| {
            let row = number(&self.row((*file, *at))[3]);
            apply(&binding, self.ty((*file, row)))
        })
    }

    fn method(&self, ty: Id, arguments: &[Ty], name: &str) -> Option<Res> {
        let package = &self.packages[self.files[ty.0].package];
        let own = text(&self.def(ty)["n"]);
        let list = package.methods.get(&(own, name))?;
        let (id, _) = self.pick(ty.0, Some(list)).or(Some((list[0], false)))?;
        let binding = rows(&self.def(id)["g"])
            .map(|row| (id.0, number(row)))
            .zip(arguments.iter().cloned())
            .collect();
        Some(Res::Func(id, binding))
    }

    // Targets

    fn node(&self, file: usize, at: (u64, u64), name: &str) -> Option<&'a Value> {
        let here = self.files[file].nodes.get(&at)?;
        super::unique(here.iter().copied().filter(|n| n["name"] == name))
    }

    fn definition(&self, id: Id) -> Option<&'a Value> {
        let def = self.def(id);
        let at = (def["l"][0].as_u64()?, def["l"][1].as_u64()?);
        self.node(id.0, at, text(&def["n"]))
    }

    /// The node that a site names, unless several declarations could be meant.
    fn target(&self, file: usize, at: usize) -> Option<&'a Value> {
        let row = self.row((file, at));
        let name = text(&row[row[0].as_str().map_or(0, |op| usize::from(op == "S") + 1)]);
        match text(&row[0]) {
            // Aliases and instantiated types are named here, not followed.
            "N" if !self.files[file].imports.contains_key(name) => {
                let (id, sure) = self.global(file, name)?;
                return sure.then(|| self.definition(id))?;
            }
            "S" => {
                if let Res::Package(package) = self.eval((file, number(&row[1]))) {
                    let (id, sure) = self.member(file, package, name)?;
                    return (sure && exported(name)).then(|| self.definition(id))?;
                }
            }
            "I" => return self.target(file, number(&row[1])),
            _ => return None,
        }
        match self.eval((file, at)) {
            Res::Func(id, _) => {
                let def = self.def(id);
                let package = &self.packages[self.files[id.0].package];
                let list = package.methods.get(&(def["on"].as_str()?, name))?;
                let (picked, sure) = self.pick(file, Some(list))?;
                sure.then(|| self.definition(picked))?
            }
            Res::Required(file, at, _) => self.node(file, at, name),
            _ => None,
        }
    }

    pub(super) fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let file = *self.paths.get(path)?;
        let node = self.target(file, site["go"].as_u64()? as usize)?;
        let name = site["referenceName"].as_str()?;
        let kind = node["kind"].as_str()?;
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
        if kind == "method" {
            return hit("instance-method", 0.9);
        }
        if name.contains('.') || self.files[file].package != self.package_of(node)? {
            return Some(Hit::imported(node));
        }
        let only = self.names.get(name).is_some_and(|pool| pool.len() == 1);
        let near = ranking::proximity(path, node["filePath"].as_str().unwrap_or(path)) >= 30;
        hit(
            "exact-match",
            match (only, near) {
                (true, _) => 0.9,
                (_, true) => 0.7,
                _ => 0.4,
            },
        )
    }

    fn package_of(&self, node: &Value) -> Option<usize> {
        let file = self.paths.get(node["filePath"].as_str()?)?;
        Some(self.files[*file].package)
    }
}

#[cfg(test)]
mod tests;
