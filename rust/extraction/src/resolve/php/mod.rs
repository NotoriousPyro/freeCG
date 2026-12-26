// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! PHP classes, functions and members, resolved by full name and type.
//!
//! `facts` reads each file once. `Index` finds classes and functions by their
//! full name in the whole project, because autoloading makes the place of a file
//! irrelevant. Members follow PHP: own, traits, parent, interfaces. A site stays
//! unresolved when a type is unknown, when a class outside the project could
//! declare the member first, and when a name has two declarations.

use super::{nodes, ranked, Files, Hit, Names, Resolver};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

pub mod face;
mod facts;
#[cfg(test)]
mod tests;
pub(crate) use facts::annotate;

const MAX_NESTING: usize = 48;
const MAX_DEPTH: usize = 24;

/// Functions that newer PHP versions or extensions have. A project that
/// declares one conditionally does not own the calls.
const POLYFILLS: &[&str] = &[
    "array_all",
    "array_any",
    "array_column",
    "array_find",
    "array_find_key",
    "array_first",
    "array_is_list",
    "array_key_first",
    "array_key_last",
    "array_last",
    "boolval",
    "error_clear_last",
    "fdiv",
    "fpow",
    "fsync",
    "get_debug_type",
    "get_mangled_object_vars",
    "get_resource_id",
    "getallheaders",
    "hash_equals",
    "hex2bin",
    "hrtime",
    "intdiv",
    "is_countable",
    "is_iterable",
    "json_validate",
    "ldap_escape",
    "preg_last_error_msg",
    "random_bytes",
    "random_int",
    "spl_object_id",
    "str_contains",
    "str_ends_with",
    "str_starts_with",
    "stream_isatty",
    "utf8_decode",
    "utf8_encode",
    "each",
    "dl",
];
const EXTENSIONS: &[&str] = &[
    "mb_",
    "ctype_",
    "iconv",
    "grapheme_",
    "normalizer_",
    "idn_",
    "uuid_",
    "apcu_",
    "password_",
    "sapi_",
    "bc",
];

/// (file, position in the facts)
type Id = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    /// No object, so it has no members.
    Scalar,
    Object(Id),
    /// Name of the class as a string.
    Name(Id),
    /// Builder of a PHPUnit mock of a class.
    Builder(Id),
    Array(Box<Ty>),
    /// One of these.
    Any(Vec<Ty>),
    /// All of these.
    All(Vec<Ty>),
}

/// Where a lookup of a member ends.
enum Found<T> {
    Here(T),
    Missing,
    /// Unknown code comes first.
    Open,
}

struct File<'a> {
    facts: &'a Value,
    nodes: HashMap<(u64, u64), &'a Value>,
}

/// What all threads share.
#[derive(Default)]
pub(super) struct Tables<'a> {
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    classes: HashMap<String, Vec<Id>>,
    functions: HashMap<String, Vec<Id>>,
    /// Classes that use a trait.
    users: HashMap<Id, Vec<Id>>,
}

/// The types found for one file. What a type is can depend on the order in which others
/// were asked for, so each file starts anew.
#[derive(Default)]
pub(super) struct State {
    types: RefCell<HashMap<Id, Ty>>,
    /// Order in which types were stored, to take back guesses.
    stored: RefCell<Vec<Id>>,
    nesting: Cell<usize>,
}

pub(super) type Index<'a> = Resolver<Tables<'a>, State>;

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn key(name: &str) -> String {
    name.trim_start_matches('\\').to_lowercase()
}

/// The alternatives of a type without duplicates.
fn any(types: Vec<Ty>) -> Ty {
    let mut parts = Vec::new();
    for ty in types {
        match ty {
            Ty::Unknown => return Ty::Unknown,
            Ty::Scalar => {}
            Ty::Any(more) => more.into_iter().for_each(|ty| {
                if !parts.contains(&ty) {
                    parts.push(ty);
                }
            }),
            ty if parts.contains(&ty) => {}
            ty => parts.push(ty),
        }
    }
    match parts.len() {
        0 => Ty::Scalar,
        1 => parts.remove(0),
        _ => Ty::Any(parts),
    }
}

/// Every known alternative.
fn each(ty: &Ty) -> &[Ty] {
    match ty {
        Ty::Any(parts) => parts,
        one => std::slice::from_ref(one),
    }
}

impl<'a> Index<'a> {
    pub(super) fn new(all: &'a Files) -> Self {
        let mut index = Self::over(Arc::default());
        for (path, file) in all.iter().filter(|(_, file)| file["php"].is_object()) {
            let index = &mut *index;
            let id = index.files.len();
            let facts = &file["php"];
            index.paths.insert(path, id);
            for (key_of, table) in [
                ("classes", &mut index.classes),
                ("functions", &mut index.functions),
            ] {
                for (at, row) in rows(&facts[key_of]).enumerate() {
                    if let Some(name) = row["n"].as_str() {
                        table.entry(key(name)).or_default().push((id, at));
                    }
                }
            }
            let mut places = HashMap::new();
            for node in nodes(file)
                .filter(|n| !matches!(n["kind"].as_str(), Some("file" | "namespace" | "import")))
            {
                if let Some(place) = node["startLine"].as_u64().zip(node["startColumn"].as_u64()) {
                    places.entry(place).or_insert(node);
                }
            }
            index.files.push(File {
                facts,
                nodes: places,
            });
        }
        let mut users: HashMap<Id, Vec<Id>> = HashMap::new();
        for (file, own) in index.files.iter().enumerate() {
            for (at, class) in rows(&own.facts["classes"]).enumerate() {
                for id in rows(&class["u"]).filter_map(|name| index.class_named(text(name))) {
                    users.entry(id).or_default().push((file, at));
                }
            }
        }
        index.users = users;
        // An alias counts where the project has no class of that name.
        let mut aliases: HashMap<String, Vec<Id>> = HashMap::new();
        for (file, own) in index.files.iter().enumerate() {
            for alias in rows(&own.facts["aliases"]) {
                if let Ty::Name(id) = index.ty((file, number(&alias[1]))) {
                    aliases.entry(key(text(&alias[0]))).or_default().push(id);
                }
            }
        }
        for (name, ids) in aliases {
            let index = &mut *index;
            let own = index.classes.entry(name).or_default();
            if own
                .iter()
                .all(|(file, at)| index.files[*file].facts["classes"][*at]["if"] == true)
            {
                *own = ids;
            }
        }
        index.begin();
        index
    }

    /// Forget the types of the last file.
    pub(super) fn begin(&self) {
        self.state.types.take();
        self.state.stored.take();
    }

    fn class_named(&self, name: &str) -> Option<Id> {
        match self.classes.get(&key(name)).map(Vec::as_slice) {
            Some([one]) => Some(*one),
            _ => None,
        }
    }

    fn class(&self, (file, at): Id) -> &'a Value {
        &self.files[file].facts["classes"][at]
    }

    fn node(&self, file: usize, row: &Value) -> Option<&'a Value> {
        let place = (row["l"][0].as_u64()?, row["l"][1].as_u64()?);
        self.files[file].nodes.get(&place).copied()
    }

    /// Search `class` and what it inherits from.
    fn member<T>(&self, class: Id, depth: usize, own: &dyn Fn(Id) -> Option<T>) -> Found<T> {
        if depth > MAX_DEPTH {
            return Found::Open;
        }
        if let Some(found) = own(class) {
            return Found::Here(found);
        }
        let row = self.class(class);
        let mut open = false;
        for list in ["u", "b", "i"] {
            let mut hits = Vec::new();
            for name in rows(&row[list]) {
                match self
                    .class_named(text(name))
                    .map(|id| self.member(id, depth + 1, own))
                {
                    Some(Found::Here(found)) => hits.push(found),
                    Some(Found::Missing) => {}
                    Some(Found::Open) | None => open = true,
                }
            }
            // Of two traits or interfaces with the member, either can be meant.
            match hits.len() {
                0 => {}
                1 if !open => return Found::Here(hits.remove(0)),
                _ => return Found::Open,
            }
        }
        if open {
            Found::Open
        } else {
            Found::Missing
        }
    }

    /// Method as (class, facts).
    fn method(&self, class: Id, name: &str, depth: usize) -> Found<(Id, &'a Value)> {
        let name = name.to_lowercase();
        let own = |id: Id| {
            let row = self.class(id);
            if let Some(method) = row["m"].get(&name) {
                return Some((id, method));
            }
            // `use A, B { A::f insteadof B; g as h; }`
            for rule in rows(&row["as"]).filter(|rule| rule[0] == name.as_str()) {
                let from: Vec<_> = match rule[1].as_str() {
                    Some(class) => vec![class],
                    None => rows(&row["u"]).map(text).collect(),
                };
                for class in from.into_iter().filter_map(|class| self.class_named(class)) {
                    if depth < MAX_DEPTH {
                        if let Found::Here(found) = self.method(class, text(&rule[2]), depth + 1) {
                            return Some(found);
                        }
                    }
                }
            }
            for rule in rows(&row["x"]).filter(|rule| rule[0] == name.as_str()) {
                let losers: Vec<_> = rows(&rule[1]).map(|n| key(text(n))).collect();
                let mut from = rows(&row["u"])
                    .map(text)
                    .filter(|n| !losers.contains(&key(n)));
                let found = from.find_map(|class| {
                    let id = self.class_named(class)?;
                    self.class(id)["m"].get(&name).map(|method| (id, method))
                });
                if found.is_some() {
                    return found;
                }
            }
            None
        };
        self.member(class, depth, &own)
    }

    /// Method of a type. All alternatives must agree.
    fn method_of(&self, ty: &Ty, name: &str) -> Option<(Id, &'a Value)> {
        let mut result: Option<(Id, &'a Value)> = None;
        for part in each(ty) {
            let found = match part {
                Ty::Object(id) | Ty::Name(id) => match self.method(*id, name, 0) {
                    // The class that uses a trait has the body of its abstract method.
                    Found::Here(found)
                        if found.1["ab"] == true && self.class(found.0)["k"] == "trait" =>
                    {
                        if found.0 == *id {
                            self.in_users(*id, name)?
                        } else {
                            found
                        }
                    }
                    Found::Here(found) => found,
                    _ => self.in_users(*id, name)?,
                },
                Ty::All(parts) => parts.iter().find_map(|part| self.method_of(part, name))?,
                _ => return None,
            };
            if result.is_some_and(|(id, method)| id != found.0 || method["l"] != found.1["l"]) {
                return None;
            }
            result = Some(found);
        }
        result
    }

    /// A trait calls a method of the classes that use it.
    fn in_users(&self, class: Id, name: &str) -> Option<(Id, &'a Value)> {
        if self.class(class)["k"] != "trait" {
            return None;
        }
        let mut found = None;
        for user in self.users.get(&class)? {
            let Found::Here(own) = self.method(*user, name, 0) else {
                return None;
            };
            if found.is_some_and(|(id, _)| id != own.0) {
                return None;
            }
            found = Some(own);
        }
        found
    }

    fn function(&self, name: &str) -> Option<(Id, &'a Value)> {
        let found = self.functions.get(&key(name))?;
        let [id] = found[..] else { return None };
        let row = &self.files[id.0].facts["functions"][id.1];
        let lower = key(name);
        let builtin = POLYFILLS.contains(&lower.as_str())
            || EXTENSIONS.iter().any(|start| lower.starts_with(start));
        (!(builtin && !lower.contains('\\'))).then_some((id, row))
    }

    /// The function of an `F` row: the one in the namespace, or the global one.
    fn called(&self, row: &Value) -> Option<(Id, &'a Value)> {
        let name = text(&row[1]);
        if self.functions.contains_key(&key(name)) {
            return self.function(name);
        }
        self.function(row[2].as_str()?)
    }

    fn ty(&self, id: Id) -> Ty {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        if let Some(known) = self.state.types.borrow().get(&id) {
            return known.clone();
        }
        if self.state.nesting.get() >= MAX_NESTING {
            return Ty::Unknown;
        }
        // A type that needs itself is unknown for the inner use.
        self.store(id, Ty::Unknown);
        self.state.nesting.set(self.state.nesting.get() + 1);
        let row = &self.files[id.0].facts["types"][id.1];
        let mut ty = if row[0] == "L" {
            self.repeated(id, row)
        } else {
            self.compute(id)
        };
        // `Shape|Circle` is `Shape`.
        if let Ty::Any(parts) = &mut ty {
            let all = parts.clone();
            parts.retain(|part| {
                !all.iter().any(|other| match (part, other) {
                    (Ty::Object(own), Ty::Object(base)) => own != base && self.is_a(*own, *base, 0),
                    _ => false,
                })
            });
            if parts.len() == 1 {
                ty = parts.remove(0);
            }
        }
        self.state.nesting.set(self.state.nesting.get() - 1);
        self.store(id, ty.clone());
        ty
    }

    fn store(&self, id: Id, ty: Ty) {
        self.state.types.borrow_mut().insert(id, ty);
        self.state.stored.borrow_mut().push(id);
    }

    /// A variable that a loop changes: before the loop and after one round.
    /// Start with the first type and repeat until nothing is added.
    fn repeated(&self, id: Id, row: &Value) -> Ty {
        let first = self.ty((id.0, number(&row[1])));
        let mark = self.state.stored.borrow().len();
        let mut guess = first.clone();
        for _ in 0..4 {
            self.store(id, guess.clone());
            let next = any(vec![first.clone(), self.ty((id.0, number(&row[2])))]);
            if next == guess {
                return guess;
            }
            for id in self.state.stored.borrow_mut().drain(mark..) {
                self.state.types.borrow_mut().remove(&id);
            }
            guess = next;
        }
        Ty::Unknown
    }

    /// Return type of a method called on `object`, which `static` means.
    /// `call` has the arguments for type parameters.
    fn result(&self, owner: Id, row: usize, object: &Ty, call: Option<(usize, &Value)>) -> Ty {
        let facts = &self.files[owner.0].facts["types"][row];
        match text(&facts[0]) {
            "static" => object.clone(),
            "self" if self.class(owner)["k"] == "trait" => object.clone(),
            "U" => any(rows(&facts[1])
                .map(|part| self.result(owner, number(part), object, call))
                .collect()),
            "A" => Ty::Array(Box::new(self.result(
                owner,
                number(&facts[1]),
                object,
                call,
            ))),
            "T" => {
                let given = call.and_then(|(file, list)| {
                    list.get(number(&facts[1]))
                        .map(|arg| self.ty((file, number(arg))))
                });
                match (given, facts[2] == true) {
                    (Some(ty), false) if !matches!(ty, Ty::Unknown | Ty::Scalar) => ty,
                    (Some(Ty::Name(id)), true) => Ty::Object(id),
                    _ => self.ty((owner.0, number(&facts[3]))),
                }
            }
            _ => self.ty((owner.0, row)),
        }
    }

    fn compute(&self, (file, at): Id) -> Ty {
        let row = &self.files[file].facts["types"][at];
        let part = |n: usize| self.ty((file, number(&row[n])));
        match text(&row[0]) {
            "X" => Ty::Scalar,
            "C" => self
                .class_named(text(&row[1]))
                .map_or(Ty::Unknown, Ty::Object),
            "self" | "static" => Ty::Object((file, number(&row[1]))),
            "parent" => {
                let class = self.class((file, number(&row[1])));
                let name = rows(&class["b"]).next().map_or("", text);
                self.class_named(name).map_or(Ty::Unknown, Ty::Object)
            }
            "U" => any(rows(&row[1])
                .map(number)
                .filter(|&n| {
                    // `Service|MockObject` in tests means both.
                    let part = &self.files[file].facts["types"][n];
                    part[0] != "C"
                        || !key(text(&part[1])).starts_with("phpunit\\framework\\mockobject\\")
                })
                .map(|n| self.ty((file, n)))
                .collect()),
            "I" => Ty::All(rows(&row[1]).map(|n| self.ty((file, number(n)))).collect()),
            "A" => Ty::Array(Box::new(part(1))),
            "S" => match part(1) {
                Ty::Object(id) => Ty::Name(id),
                _ => Ty::Unknown,
            },
            "O" => match part(1) {
                Ty::Name(id) | Ty::Object(id) => Ty::Object(id),
                _ => Ty::Unknown,
            },
            "Q" => self.class_named(text(&row[1])).map_or(Ty::Scalar, Ty::Name),
            "T" => part(3),
            "N" => self.narrowed(part(1), part(2)),
            "E" | "[]" => any(each(&part(1))
                .iter()
                .map(|ty| match ty {
                    Ty::Array(inner) => (**inner).clone(),
                    Ty::Object(_) if row[0] == "[]" => match self.method_of(ty, "offsetGet") {
                        Some((owner, method)) => self.result(owner, number(&method["t"]), ty, None),
                        None => Ty::Unknown,
                    },
                    Ty::Object(_) => match self.method_of(ty, "getIterator") {
                        Some((owner, method)) => {
                            match self.result(owner, number(&method["t"]), ty, None) {
                                Ty::Array(inner) => *inner,
                                _ => Ty::Unknown,
                            }
                        }
                        None => Ty::Unknown,
                    },
                    _ => Ty::Unknown,
                })
                .collect()),
            "P" | "K" => {
                let list = if row[0] == "P" { "f" } else { "c" };
                let name = text(&row[2]);
                any(each(&part(1))
                    .iter()
                    .map(|ty| {
                        let (Ty::Object(id) | Ty::Name(id)) = ty else {
                            return Ty::Unknown;
                        };
                        let own =
                            |id: Id| self.class(id)[list].get(name).map(|row| (id, number(row)));
                        match self.member(*id, 0, &own) {
                            Found::Here((owner, row)) => self.result(owner, row, ty, None),
                            _ => Ty::Unknown,
                        }
                    })
                    .collect())
            }
            "M" | "SM" => {
                let object = part(1);
                let name = text(&row[2]);
                any(each(&object)
                    .iter()
                    .map(|ty| match self.method_of(ty, name) {
                        Some((owner, method)) => {
                            let receiver = match ty {
                                Ty::Name(id) => Ty::Object(*id),
                                other => other.clone(),
                            };
                            self.result(
                                owner,
                                number(&method["t"]),
                                &receiver,
                                Some((file, &row[3])),
                            )
                        }
                        None => self.mock(ty, name, number(&row[3][0]), file),
                    })
                    .collect())
            }
            "F" => match self.called(row) {
                Some((id, function)) => self.result(
                    (id.0, 0),
                    number(&function["t"]),
                    &Ty::Unknown,
                    Some((file, &row[3])),
                ),
                None => {
                    let name = row[2].as_str().unwrap_or(text(&row[1])).to_lowercase();
                    let given = || self.ty((file, number(&row[3][0])));
                    match name.as_str() {
                        "array_pop" | "array_shift" | "end" | "reset" | "current" | "next"
                        | "prev" | "max" | "min" => match given() {
                            Ty::Array(inner) => *inner,
                            _ => Ty::Unknown,
                        },
                        "array_filter"
                        | "array_values"
                        | "array_reverse"
                        | "array_slice"
                        | "array_unique"
                        | "iterator_to_array"
                        | "array_diff_key"
                        | "array_intersect_key" => given(),
                        "array_merge" | "array_replace" => any(rows(&row[3])
                            .map(|arg| self.ty((file, number(arg))))
                            .collect()),
                        _ => Ty::Unknown,
                    }
                }
            },
            _ => Ty::Unknown,
        }
    }

    /// A value of type `old` that is also a `new`.
    fn narrowed(&self, old: Ty, new: Ty) -> Ty {
        let Ty::Object(class) = new else { return new };
        let mut parts = Vec::new();
        for part in each(&old) {
            match part {
                Ty::Object(id) if self.is_a(*id, class, 0) => parts.push(part.clone()),
                Ty::Object(id) if !self.is_a(class, *id, 0) => {
                    parts.push(Ty::All(vec![Ty::Object(class), part.clone()]))
                }
                _ => return new,
            }
        }
        // A class can only be a second class by inheritance.
        if parts.len() == 1 {
            parts.remove(0)
        } else {
            new
        }
    }

    fn is_a(&self, class: Id, base: Id, depth: usize) -> bool {
        class == base
            || depth < MAX_DEPTH
                && ["b", "i"]
                    .iter()
                    .flat_map(|list| rows(&self.class(class)[*list]))
                    .any(|name| {
                        self.class_named(text(name))
                            .is_some_and(|id| self.is_a(id, base, depth + 1))
                    })
    }

    /// PHPUnit makes a mock of the class in the first argument.
    fn mock(&self, object: &Ty, name: &str, argument: usize, file: usize) -> Ty {
        match (object, name) {
            (Ty::Builder(id), "getMock" | "getMockForAbstractClass") => Ty::Object(*id),
            (Ty::Builder(id), _) => Ty::Builder(*id),
            (
                Ty::Object(class),
                "createMock"
                | "createStub"
                | "createPartialMock"
                | "createConfiguredMock"
                | "createConfiguredStub"
                | "getMockForAbstractClass"
                | "getMockBuilder",
            ) if matches!(self.method(*class, name, 0), Found::Open) => {
                match self.ty((file, argument)) {
                    Ty::Name(id) if name == "getMockBuilder" => Ty::Builder(id),
                    Ty::Name(id) => Ty::Object(id),
                    _ => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        }
    }

    fn target(&self, file: usize, at: usize) -> Option<&'a Value> {
        let row = &self.files[file].facts["types"][at];
        match text(&row[0]) {
            "M" | "SM" => {
                let ((owner, _), method) =
                    self.method_of(&self.ty((file, number(&row[1]))), text(&row[2]))?;
                self.node(owner, method)
            }
            "F" => {
                let ((owner, _), function) = self.called(row)?;
                self.node(owner, function)
            }
            "C" | "self" | "static" | "parent" | "O" => {
                let Ty::Object(id) = self.ty((file, at)) else {
                    return None;
                };
                self.node(id.0, self.class(id))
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
        let name = site["referenceName"].as_str()?;
        let kind = site["referenceKind"].as_str()?;
        if kind == "imports" {
            // The kernel writes every import with both separators.
            if name.contains("::") || !name.contains('\\') {
                let id = self.class_named(&name.replace("::", "\\"));
                if let Some(node) = id.and_then(|id| self.node(id.0, self.class(id))) {
                    return Some(Hit::qualified(node));
                }
            }
            let function = self.functions.get(&key(name)).filter(|f| f.len() == 1)?[0];
            let row = &self.files[function.0].facts["functions"][function.1];
            return self.node(function.0, row).map(Hit::qualified);
        }
        let node = self.target(file, site["php"].as_u64()? as usize)?;
        if kind == "function_ref" {
            return Some(Hit {
                node,
                strategy: "function-ref",
                confidence: 0.95,
            });
        }
        if let (Some((object, _)), "method") = (name.rsplit_once('.'), text(&node["kind"])) {
            return Some(super::dynamic::received(node, object));
        }
        if name.contains(['\\', ':']) {
            return Some(Hit::qualified(node));
        }
        let confidence = match ranked(names, files, path, "php", site, name) {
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
