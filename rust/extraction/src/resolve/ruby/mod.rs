// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Ruby constants, modules and methods.
//!
//! `facts` reads each file once. `Index` joins the bodies of a module from all
//! files, looks constants up through the modules around a name, and follows the
//! method order of Ruby: prepended modules, own methods, included modules, the
//! superclass. The receiver of a call needs a known type: `self`, a constant, or
//! a value made by `new`. A site stays unresolved when the type is unknown, when
//! a class outside the project could have the method first, and when a method has
//! two definitions.

use super::{file_path_hit, nodes, ranking, reachable, Files, Hit, Names};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod facts;
#[cfg(test)]
mod tests;
pub(crate) use facts::annotate;

const MAX_NESTING: usize = 40;
const MAX_DEPTH: usize = 24;

/// Modules of the standard library with the methods that a class gets.
const STANDARD: &[(&str, &[&str])] = &[
    (
        "Comparable",
        &["clamp", "between?", "==", "<", ">", "<=", ">="],
    ),
    ("Kernel", &[]),
    ("Singleton", &["instance"]),
    (
        "Forwardable",
        &[
            "def_delegator",
            "def_delegators",
            "delegate",
            "instance_delegate",
        ],
    ),
    (
        "Enumerable",
        &[
            "all?",
            "any?",
            "chunk",
            "collect",
            "count",
            "cycle",
            "detect",
            "drop",
            "each_entry",
            "each_slice",
            "each_with_index",
            "each_with_object",
            "entries",
            "filter",
            "filter_map",
            "find",
            "find_all",
            "find_index",
            "first",
            "flat_map",
            "group_by",
            "include?",
            "inject",
            "lazy",
            "map",
            "max",
            "member?",
            "min",
            "minmax",
            "none?",
            "one?",
            "partition",
            "reduce",
            "reject",
            "reverse_each",
            "select",
            "sort",
            "sort_by",
            "sum",
            "take",
            "tally",
            "to_a",
            "to_h",
            "to_set",
            "uniq",
            "zip",
        ],
    ),
];

/// Classes of test frameworks and the modules that they include or inherit from.
/// Projects add their own assertions there.
const FRAMEWORK: &[(&str, &[&str])] = &[
    ("Minitest::Test", &["Minitest::Assertions"]),
    (
        "Minitest::Spec",
        &["Minitest::Test", "Minitest::Assertions"],
    ),
    (
        "ActiveSupport::TestCase",
        &["Minitest::Test", "Minitest::Assertions"],
    ),
    ("Test::Unit::TestCase", &["Test::Unit::Assertions"]),
];

/// Methods that every object has. They come after the modules of the project.
const OBJECT: &[&str] = &[
    "!",
    "!=",
    "==",
    "===",
    "Array",
    "Float",
    "Hash",
    "Integer",
    "String",
    "abort",
    "at_exit",
    "binding",
    "block_given?",
    "caller",
    "catch",
    "class",
    "clone",
    "define_singleton_method",
    "display",
    "dup",
    "enum_for",
    "eql?",
    "equal?",
    "exit",
    "extend",
    "fail",
    "format",
    "freeze",
    "frozen?",
    "gets",
    "hash",
    "inspect",
    "instance_of?",
    "instance_variable_get",
    "instance_variable_set",
    "is_a?",
    "kind_of?",
    "lambda",
    "load",
    "loop",
    "method",
    "methods",
    "nil?",
    "object_id",
    "open",
    "p",
    "print",
    "printf",
    "proc",
    "public_send",
    "putc",
    "puts",
    "raise",
    "rand",
    "require",
    "require_relative",
    "respond_to?",
    "send",
    "sleep",
    "sprintf",
    "srand",
    "system",
    "tap",
    "then",
    "throw",
    "to_s",
    "warn",
    "yield_self",
];

/// (file, position in the facts)
type Id = (usize, usize);
type Name = Rc<str>;

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    Nil,
    /// The module or class itself.
    Module(Name),
    Instance(Name),
    /// The class of an object that includes the module.
    Host(Name),
    Array(Box<Ty>),
    Any(Vec<Ty>),
}

#[derive(Clone)]
enum Found<'a> {
    /// Facts of a method, in this file.
    Here(usize, &'a Value),
    Missing,
    /// Unknown code comes first, or there are several definitions.
    Open,
}

/// What a constant names: a module, or a value assigned at (file, facts).
#[derive(Clone)]
enum Constant<'a> {
    Module(Name),
    Value(usize, &'a Value),
}

struct File<'a> {
    facts: &'a Value,
    nodes: HashMap<(u64, u64), &'a Value>,
    names: Vec<Option<Name>>,
    /// Files that this one requires, and itself.
    required: HashSet<usize>,
}

pub(super) struct Index<'a> {
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    /// Bodies of each module by full name.
    modules: HashMap<Name, Vec<Id>>,
    constants: HashMap<String, Vec<(usize, &'a Value)>>,
    /// Modules and the classes that include them, or that they extend.
    users: HashMap<Name, Vec<(Name, bool)>>,
    types: RefCell<HashMap<Id, Ty>>,
    nesting: Cell<usize>,
}

fn rows(value: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn any(types: Vec<Ty>) -> Ty {
    let mut parts = Vec::new();
    for ty in types {
        match ty {
            Ty::Unknown => return Ty::Unknown,
            Ty::Nil => {}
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
        0 => Ty::Nil,
        1 => parts.remove(0),
        _ => Ty::Any(parts),
    }
}

fn each(ty: &Ty) -> &[Ty] {
    match ty {
        Ty::Any(parts) => parts,
        one => std::slice::from_ref(one),
    }
}

impl<'a> Index<'a> {
    pub(super) fn new(all: &'a Files) -> Self {
        let mut index = Self {
            files: Vec::new(),
            paths: HashMap::new(),
            modules: HashMap::new(),
            constants: HashMap::new(),
            users: HashMap::new(),
            types: RefCell::default(),
            nesting: Cell::new(0),
        };
        for (path, file) in all.iter().filter(|(_, file)| file["ruby"].is_object()) {
            index.paths.insert(path, index.files.len());
            let mut places = HashMap::new();
            for node in
                nodes(file).filter(|n| !matches!(n["kind"].as_str(), Some("file" | "import")))
            {
                if let Some(place) = node["startLine"].as_u64().zip(node["startColumn"].as_u64()) {
                    places.entry(place).or_insert(node);
                }
            }
            index.files.push(File {
                facts: &file["ruby"],
                nodes: places,
                names: Vec::new(),
                required: HashSet::new(),
            });
        }
        // `class A::B` needs the place of `A`, which the first round finds.
        for round in 0..2 {
            let mut modules: HashMap<Name, Vec<Id>> = HashMap::new();
            let mut all_names = Vec::new();
            for (file, own) in index.files.iter().enumerate() {
                let mut names: Vec<Option<Name>> = Vec::new();
                for (at, scope) in rows(&own.facts["scopes"]).enumerate() {
                    let outer = scope["p"].as_u64().and_then(|p| names[p as usize].clone());
                    let name = match scope["n"].as_str() {
                        // Bodies without a name are modules of their own.
                        None => (at != 0).then(|| {
                            format!("{}#{file}:{at}", outer.as_deref().unwrap_or_default())
                        }),
                        Some(name) => {
                            let outer = outer.as_deref().map(|name| {
                                if scope_is_block(own.facts, scope) {
                                    ""
                                } else {
                                    name
                                }
                            });
                            Some(index.full(outer.unwrap_or_default(), name, round == 1))
                        }
                    };
                    let name: Option<Name> = name.map(Name::from);
                    if let Some(name) = &name {
                        modules.entry(name.clone()).or_default().push((file, at));
                    }
                    names.push(name);
                }
                all_names.push(names);
            }
            index.modules = modules;
            for (file, names) in index.files.iter_mut().zip(all_names) {
                file.names = names;
            }
        }
        for (file, own) in index.files.iter().enumerate() {
            for (at, scope) in rows(&own.facts["scopes"]).enumerate() {
                let outer = own.names[at]
                    .as_deref()
                    .filter(|_| scope["k"] != "block")
                    .unwrap_or_default();
                for (name, value) in scope["c"].as_object().into_iter().flatten() {
                    let full = if outer.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{outer}::{name}")
                    };
                    index.constants.entry(full).or_default().push((file, value));
                }
            }
        }
        index.required(all);
        let mut users: HashMap<Name, Vec<(Name, bool)>> = HashMap::new();
        let mut hooks = Vec::new();
        for (file, own) in index.files.iter().enumerate() {
            for (at, scope) in rows(&own.facts["scopes"]).enumerate() {
                let Some(user) = &own.names[at] else { continue };
                for list in ["inc", "pre", "ext", "hook"] {
                    for row in rows(&scope[list]) {
                        let Ty::Module(name) = index.ty((file, number(row))) else {
                            continue;
                        };
                        if list == "hook" {
                            hooks.push((user.clone(), name));
                            continue;
                        }
                        let entry = (user.clone(), list == "ext");
                        let list = users.entry(name).or_default();
                        if !list.contains(&entry) {
                            list.push(entry);
                        }
                    }
                }
            }
        }
        for (module, extra) in hooks {
            let hosts: Vec<_> = users
                .get(&module)
                .into_iter()
                .flatten()
                .map(|(user, _)| (user.clone(), true))
                .collect();
            let list = users.entry(extra).or_default();
            list.extend(hosts);
        }
        index.users = users;
        index.types.take();
        index
    }

    /// Full name of a module declared as `name` inside `outer`.
    fn full(&self, outer: &str, name: &str, known: bool) -> String {
        if let Some(name) = name.strip_prefix("::") {
            return name.to_owned();
        }
        if let Some((head, _)) = name.split_once("::").filter(|_| known) {
            let mut around = outer;
            while !around.is_empty() {
                if self
                    .modules
                    .contains_key(format!("{around}::{head}").as_str())
                {
                    return format!("{around}::{name}");
                }
                around = around.rsplit_once("::").map_or("", |(outer, _)| outer);
            }
            return name.to_owned();
        }
        if outer.is_empty() {
            name.to_owned()
        } else {
            format!("{outer}::{name}")
        }
    }

    fn required(&mut self, all: &'a Files) {
        let mut direct: Vec<Vec<usize>> = Vec::new();
        for (path, _) in all.iter().filter(|(_, file)| file["ruby"].is_object()) {
            let sites = rows(&all[path]["unresolvedReferences"])
                .filter(|site| site["referenceKind"] == "imports");
            direct.push(
                sites
                    .filter_map(|site| self.file(path, text(&site["referenceName"])))
                    .collect(),
            );
        }
        for file in 0..self.files.len() {
            let mut reached = HashSet::from([file]);
            let mut pending = vec![file];
            while let Some(next) = pending.pop() {
                pending.extend(direct[next].iter().copied().filter(|&n| reached.insert(n)));
            }
            self.files[file].required = reached;
        }
    }

    /// The file of `require` or `require_relative`.
    fn file(&self, path: &str, name: &str) -> Option<usize> {
        let name = name.strip_suffix(".rb").unwrap_or(name);
        let mut around = path;
        while let Some((directory, _)) = around.rsplit_once('/') {
            for root in ["", "lib/"] {
                if let Some(&file) = self
                    .paths
                    .get(format!("{directory}/{root}{name}.rb").as_str())
                {
                    return Some(file);
                }
            }
            around = directory;
        }
        let known = |name: String| self.paths.get(name.as_str()).copied();
        known(format!("{name}.rb")).or_else(|| known(format!("lib/{name}.rb")))
    }

    fn scope(&self, (file, at): Id) -> &'a Value {
        &self.files[file].facts["scopes"][at]
    }

    fn bodies(&self, name: &str) -> &[Id] {
        self.modules.get(name).map_or(&[], Vec::as_slice)
    }

    // Constants

    fn constant_in(&self, outer: &str, name: &str) -> Option<Constant<'a>> {
        let full = if outer.is_empty() {
            name.to_owned()
        } else {
            format!("{outer}::{name}")
        };
        if let Some((module, _)) = self.modules.get_key_value(full.as_str()) {
            return Some(Constant::Module(module.clone()));
        }
        let values = self.constants.get(&full)?;
        let (file, value) = values[0];
        Some(Constant::Value(
            file,
            if values.len() == 1 {
                value
            } else {
                &Value::Null
            },
        ))
    }

    /// Search a module and its ancestors.
    fn constant_of(&self, module: &str, name: &str, depth: usize) -> Option<Constant<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.constant_in(module, name).or_else(|| {
            self.ancestors(module)
                .into_iter()
                .flatten()
                .find_map(|above| self.constant_of(&above, name, depth + 1))
        })
    }

    fn constant(&self, (file, at): Id, path: &str) -> Option<Constant<'a>> {
        let own = &self.files[file];
        let (head, rest) = match path.strip_prefix("::") {
            Some(path) => ("", path),
            None => path.split_once("::").map_or((path, ""), |(a, b)| (a, b)),
        };
        let mut found = None;
        if !head.is_empty() {
            let mut scope = at;
            let mut around = Vec::new();
            while scope != 0 {
                around.push(scope);
                scope = number(&own.facts["scopes"][scope]["p"]);
            }
            let named = |scope: usize| own.names[scope].as_deref().unwrap_or_default();
            found = around
                .iter()
                .filter(|&&scope| own.facts["scopes"][scope]["k"] != "block")
                .find_map(|&scope| self.constant_in(named(scope), head))
                .or_else(|| {
                    around
                        .first()
                        .and_then(|&scope| self.constant_of(named(scope), head, 0))
                })
                .or_else(|| self.constant_in("", head));
            found.as_ref()?;
        }
        for name in rest.split("::").filter(|name| !name.is_empty()) {
            found = match found {
                None => self.constant_in("", name),
                Some(Constant::Module(module)) => self.constant_of(&module, name, 0),
                Some(Constant::Value(file, value)) => match self.ty((file, number(&value["t"]))) {
                    Ty::Module(module) => self.constant_of(&module, name, 0),
                    _ => None,
                },
            };
            found.as_ref()?;
        }
        found
    }

    // Methods

    /// Modules before and after the methods of a module: included ones and the
    /// superclass. `None` stands for code outside the project.
    fn ancestors(&self, module: &str) -> Vec<Option<Name>> {
        let mut list = Vec::new();
        for (_, row) in self.mixins(module, "inc") {
            list.push(row);
        }
        list.extend(self.superclass(module));
        list
    }

    /// Modules in lists of all bodies, the last one first.
    fn mixins(&self, module: &str, list: &str) -> Vec<(Id, Option<Name>)> {
        let mut found = Vec::new();
        for &id in self.bodies(module).iter().rev() {
            for row in rows(&self.scope(id)[list]).rev() {
                let ty = self.ty((id.0, number(row)));
                found.push((
                    id,
                    if let Ty::Module(name) = ty {
                        Some(name)
                    } else {
                        None
                    },
                ));
            }
        }
        found
    }

    /// `Some(None)` is a class outside the project.
    fn superclass(&self, module: &str) -> Option<Option<Name>> {
        let (id, row) = self
            .bodies(module)
            .iter()
            .find_map(|&id| self.scope(id)["sup"].as_u64().map(|row| (id, row)))?;
        match row as usize {
            // `Class.new` without a base.
            1 => None,
            row => Some(match self.ty((id.0, row)) {
                Ty::Module(name) => Some(name),
                _ => None,
            }),
        }
    }

    /// Method in the bodies of one module.
    fn own(&self, module: &str, name: &str, single: bool, depth: usize) -> Found<'a> {
        let (list, aliases) = if single { ("s", "sal") } else { ("m", "al") };
        let mut found = Found::Missing;
        let mut add = |own: Found<'a>| {
            found = match (&found, own) {
                (Found::Missing, own) => own,
                (_, Found::Missing) => return,
                (Found::Here(file, method), Found::Here(other, again))
                    if file == &other && std::ptr::eq(*method, again) =>
                {
                    return
                }
                _ => Found::Open,
            }
        };
        for &id in self.bodies(module) {
            let scope = self.scope(id);
            let mut method = scope[list].get(name);
            // `module_function` copies methods to the module.
            if single
                && method.is_none()
                && (scope["both"] == true || rows(&scope["fn"]).any(|n| n == name))
            {
                method = scope["m"].get(name);
            }
            if let Some(method) = method {
                add(if method["many"] == true {
                    Found::Open
                } else {
                    Found::Here(id.0, method)
                });
            }
            for pair in rows(&scope[aliases]).filter(|pair| pair[0] == name && pair[1] != name) {
                if depth < MAX_DEPTH {
                    add(self.method(module, text(&pair[1]), single, depth + 1));
                }
            }
        }
        found
    }

    /// Follow the method order of an instance, or of the module itself.
    fn method(&self, module: &str, name: &str, single: bool, depth: usize) -> Found<'a> {
        if depth > MAX_DEPTH {
            return Found::Open;
        }
        for (_, before) in self.mixins(module, "pre").into_iter().filter(|_| !single) {
            match before.map_or(Found::Open, |m| self.method(&m, name, false, depth + 1)) {
                Found::Missing => {}
                found => return found,
            }
        }
        match self.own(module, name, single, depth) {
            Found::Missing => self.above(module, name, single, depth),
            found => found,
        }
    }

    /// Search what comes after the own methods of a module.
    fn above(&self, module: &str, name: &str, single: bool, depth: usize) -> Found<'a> {
        let mut mixed: Vec<(Id, usize, bool)> = Vec::new();
        for &id in self.bodies(module).iter().rev() {
            for row in rows(&self.scope(id)[if single { "ext" } else { "inc" }]).rev() {
                mixed.push((id, number(row), false));
            }
            // An included module can extend the class with another one.
            for row in rows(&self.scope(id)["inc"]).rev().filter(|_| single) {
                mixed.push((id, number(row), true));
            }
        }
        for (id, row, hook) in mixed {
            let Ty::Module(mixin) = self.ty((id.0, row)) else {
                let written = &self.files[id.0].facts["types"][row];
                let known = STANDARD.iter().find(|(module, _)| written[2] == *module);
                if hook || known.is_some_and(|(_, names)| !names.contains(&name)) {
                    continue;
                }
                return Found::Open;
            };
            if hook {
                for &body in self.bodies(&mixin) {
                    for row in rows(&self.scope(body)["hook"]) {
                        if let Ty::Module(extra) = self.ty((body.0, number(row))) {
                            match self.method(&extra, name, false, depth + 1) {
                                Found::Missing => {}
                                found => return found,
                            }
                        }
                    }
                }
                continue;
            }
            // `extend self`
            if &*mixin == module && single {
                match self.own(module, name, false, depth) {
                    Found::Missing => continue,
                    found => return found,
                }
            }
            match self.method(&mixin, name, false, depth + 1) {
                Found::Missing => {}
                found => return found,
            }
        }
        // A block runs in an object that the code around it does not show.
        if let Some(&id) = self
            .bodies(module)
            .first()
            .filter(|&&id| self.scope(id)["k"] == "block")
        {
            let outer = number(&self.scope(id)["p"]);
            return match self.files[id.0].names[outer]
                .clone()
                .filter(|_| self.scope((id.0, outer))["k"] == "block")
            {
                Some(outer) => self.method(&outer, name, single, depth + 1),
                None => Found::Missing,
            };
        }
        match self.superclass(module) {
            None => self
                .framework(module, name, single)
                .unwrap_or(Found::Missing),
            Some(None) => {
                let base = self.bodies(module).iter().find_map(|&id| {
                    let row = self.scope(id)["sup"].as_u64()?;
                    self.files[id.0].facts["types"][row as usize][2].as_str()
                });
                self.framework(base.unwrap_or_default(), name, single)
                    .unwrap_or(Found::Open)
            }
            Some(Some(base)) if &*base == module => Found::Open,
            Some(Some(base)) => self.method(&base, name, single, depth + 1),
        }
    }

    fn framework(&self, class: &str, name: &str, single: bool) -> Option<Found<'a>> {
        let (_, modules) = FRAMEWORK
            .iter()
            .find(|(known, _)| *known == class.trim_start_matches("::") && !single)?;
        modules
            .iter()
            .map(|module| self.own(module, name, false, 0))
            .find(|found| !matches!(found, Found::Missing))
    }

    /// A call without a receiver in this scope.
    fn bare(&self, (file, at): Id, single: bool, name: &str, inside: bool) -> Found<'a> {
        let own = &self.files[file];
        let mut missing = true;
        if let Some(module) = own.names[at].as_deref() {
            let mut found = self.method(module, name, single, 0);
            if single && (inside || own.facts["scopes"][at]["k"] == "block") {
                // A test block such as `describe` runs its inner blocks in an instance.
                found = match (self.method(module, name, false, 0), found) {
                    (Found::Missing, found) | (found, Found::Missing) => found,
                    // Unknown methods of the class, as in a class of tests.
                    (found @ Found::Here(..), Found::Open) if inside => found,
                    _ => Found::Open,
                };
            }
            match found {
                Found::Here(file, method) => return Found::Here(file, method),
                Found::Open => missing = false,
                Found::Missing => {}
            }
            if missing
                && !single
                && own.facts["scopes"][at]["k"] == "module"
                && !OBJECT.contains(&name)
            {
                match self.in_users(module, name, 0) {
                    Found::Missing => {}
                    found => return found,
                }
            }
        }
        if !missing {
            return Found::Open;
        }
        self.function(file, name)
    }

    /// All classes that include a module have the same method.
    fn in_users(&self, module: &str, name: &str, depth: usize) -> Found<'a> {
        let mut found = Found::Missing;
        for (user, single) in self.users.get(module).into_iter().flatten() {
            let own = match self.method(user, name, *single, depth + 1) {
                Found::Missing if depth < 4 && !single => self.in_users(user, name, depth + 1),
                own => own,
            };
            // The method of another object has its own site.
            if matches!(own, Found::Here(_, method) if method["other"] == true) {
                continue;
            }
            match (&found, own) {
                (Found::Missing, Found::Here(file, method)) => found = Found::Here(file, method),
                (Found::Here(_, method), Found::Here(_, again)) if std::ptr::eq(*method, again) => {
                }
                _ => return Found::Open,
            }
        }
        found
    }

    /// The same for a method of the classes themselves.
    fn in_hosts(&self, module: &str, name: &str) -> Found<'a> {
        let mut found = Found::Missing;
        for (user, _) in self
            .users
            .get(module)
            .into_iter()
            .flatten()
            .filter(|(_, single)| !single)
        {
            match (&found, self.method(user, name, true, 0)) {
                (Found::Missing, Found::Here(file, method)) => found = Found::Here(file, method),
                (Found::Here(_, method), Found::Here(_, again)) if std::ptr::eq(*method, again) => {
                }
                _ => return Found::Open,
            }
        }
        found
    }

    /// Whether the body is of a module and not of a class.
    fn mixin(&self, module: &str) -> bool {
        self.bodies(module)
            .first()
            .is_some_and(|&id| self.scope(id)["k"] == "module")
    }

    fn class_of(&self, module: &Name) -> Ty {
        if self.mixin(module) {
            Ty::Host(module.clone())
        } else {
            Ty::Module(module.clone())
        }
    }

    /// Methods outside of any class, in this file or one that it requires.
    fn function(&self, file: usize, name: &str) -> Found<'a> {
        let mut found = Found::Missing;
        let mut here: Vec<_> = self.files[file].required.iter().copied().collect();
        here.sort_unstable();
        for file in here {
            if let Some(method) = self.files[file].facts["scopes"][0]["m"].get(name) {
                if !matches!(found, Found::Missing) || method["many"] == true {
                    return Found::Open;
                }
                found = Found::Here(file, method);
            }
        }
        found
    }

    /// Method of a value. All alternatives must agree.
    fn method_of(&self, ty: &Ty, name: &str) -> Found<'a> {
        let mut result = Found::Missing;
        for part in each(ty) {
            let found = match part {
                Ty::Instance(module) => match self.method(module, name, false, 0) {
                    Found::Missing if !OBJECT.contains(&name) => self.in_users(module, name, 0),
                    found => found,
                },
                Ty::Host(module) => self.in_hosts(module, name),
                Ty::Module(module) => self.method(module, name, true, 0),
                _ => Found::Open,
            };
            match (&result, found) {
                (Found::Missing, Found::Here(file, method)) => result = Found::Here(file, method),
                (Found::Here(_, method), Found::Here(_, again)) if std::ptr::eq(*method, again) => {
                }
                (_, Found::Missing) if each(ty).len() == 1 => {}
                _ => return Found::Open,
            }
        }
        result
    }

    // Types

    fn ty(&self, id: Id) -> Ty {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        if let Some(known) = self.types.borrow().get(&id) {
            return known.clone();
        }
        if self.nesting.get() >= MAX_NESTING {
            return Ty::Unknown;
        }
        // A type that needs itself is unknown for the inner use.
        self.types.borrow_mut().insert(id, Ty::Unknown);
        self.nesting.set(self.nesting.get() + 1);
        let ty = self.compute(id);
        self.nesting.set(self.nesting.get() - 1);
        self.types.borrow_mut().insert(id, ty.clone());
        ty
    }

    /// Result of a method called on `object`.
    fn result(&self, found: Found<'a>, object: &Ty) -> Ty {
        let Found::Here(file, method) = found else {
            return Ty::Unknown;
        };
        let row = number(&method["t"]);
        let facts = &self.files[file].facts["types"][row];
        match text(&facts[0]) {
            // `self` is the receiver, which can be of a subclass.
            "self" => object.clone(),
            "B" if facts[3] == "new" => match object {
                Ty::Module(name) => Ty::Instance(name.clone()),
                _ => Ty::Unknown,
            },
            _ => self.ty((file, row)),
        }
    }

    fn compute(&self, (file, at): Id) -> Ty {
        let own = &self.files[file];
        let row = &own.facts["types"][at];
        let part = |n: usize| self.ty((file, number(&row[n])));
        let me = |scope: usize, single: &Value| match own.names[scope].clone() {
            Some(name) if own.facts["scopes"][scope]["k"] != "block" => {
                if single == true {
                    Ty::Module(name)
                } else {
                    Ty::Instance(name)
                }
            }
            _ => Ty::Unknown,
        };
        match text(&row[0]) {
            "X" => Ty::Nil,
            "C" => match self.constant((file, number(&row[1])), text(&row[2])) {
                Some(Constant::Module(name)) => Ty::Module(name),
                Some(Constant::Value(file, value)) => self.ty((file, number(&value["t"]))),
                None => Ty::Unknown,
            },
            "mod" => own.names[number(&row[1])]
                .clone()
                .map_or(Ty::Unknown, Ty::Module),
            "K" => match self.modules.get_key_value(text(&row[1])) {
                Some((name, _)) => Ty::Instance(name.clone()),
                None => Ty::Unknown,
            },
            "self" => me(number(&row[1]), &row[2]),
            "L" => part(3),
            "N" => any(each(&part(1))
                .iter()
                .map(|ty| {
                    if let Ty::Module(name) = ty {
                        Ty::Instance(name.clone())
                    } else {
                        Ty::Unknown
                    }
                })
                .collect()),
            "U" => any(rows(&row[1]).map(|n| self.ty((file, number(n)))).collect()),
            "A" => Ty::Array(Box::new(part(1))),
            "E" => match part(1) {
                Ty::Array(inner) => *inner,
                _ => Ty::Unknown,
            },
            "I" => self.variable((file, number(&row[1])), row[2] == true, text(&row[3])),
            "B" => {
                let scope = (file, number(&row[1]));
                let object = me(scope.1, &row[2]);
                match (
                    text(&row[3]),
                    self.bare(scope, row[2] == true, text(&row[3]), row[4] == true),
                ) {
                    ("new", Found::Missing | Found::Open) => match object {
                        Ty::Module(name) => Ty::Instance(name),
                        _ => Ty::Unknown,
                    },
                    ("class", Found::Missing | Found::Open) => match object {
                        Ty::Instance(name) => self.class_of(&name),
                        _ => Ty::Unknown,
                    },
                    (_, found) => self.result(found, &object),
                }
            }
            "M" => {
                let name = text(&row[2]);
                any(each(&part(1))
                    .iter()
                    .map(|ty| match (self.method_of(ty, name), ty) {
                        (found @ Found::Here(..), _) => self.result(found, ty),
                        (_, Ty::Module(module)) if name == "new" => Ty::Instance(module.clone()),
                        // Hash, Array and Struct make objects with `[]` too.
                        (Found::Open, Ty::Module(module)) if name == "[]" => {
                            Ty::Instance(module.clone())
                        }
                        (_, Ty::Instance(module)) if name == "class" => self.class_of(module),
                        (_, Ty::Array(inner)) => match name {
                            "first" | "last" | "pop" | "shift" | "[]" | "find" | "detect"
                            | "sample" | "min_by" | "max_by" => (**inner).clone(),
                            "select" | "reject" | "sort_by" | "reverse" | "compact" | "to_a"
                            | "uniq" | "filter" | "freeze" | "dup" | "each" | "sort" | "take"
                            | "drop" => ty.clone(),
                            _ => Ty::Unknown,
                        },
                        (_, Ty::Instance(_) | Ty::Module(_))
                            if matches!(name, "freeze" | "dup" | "clone" | "tap" | "itself") =>
                        {
                            ty.clone()
                        }
                        _ => Ty::Unknown,
                    })
                    .collect())
            }
            _ => Ty::Unknown,
        }
    }

    /// Every assignment in the bodies of the module and its superclasses.
    fn variable(&self, (file, at): Id, single: bool, name: &str) -> Ty {
        let list = if single { "siv" } else { "iv" };
        let mut types = Vec::new();
        let Some(module) = &self.files[file].names[at] else {
            // Blocks of a file without classes, as in tests.
            types.extend(
                rows(&self.scope((file, at))[list][name]).map(|row| self.ty((file, number(row)))),
            );
            return if types.is_empty() {
                Ty::Unknown
            } else {
                any(types)
            };
        };
        let mut next = Some(module.clone());
        for _ in 0..MAX_DEPTH {
            let Some(module) = next else { break };
            for &id in self.bodies(&module) {
                types.extend(
                    rows(&self.scope(id)[list][name]).map(|row| self.ty((id.0, number(row)))),
                );
            }
            next = self.superclass(&module).flatten();
        }
        // Without an assignment the value comes from elsewhere.
        if types.is_empty() {
            Ty::Unknown
        } else {
            any(types)
        }
    }

    // Sites

    /// Of several bodies of a module, the one in the file named after it. Files
    /// that `from` requires come first, because others can be of another program.
    fn module_node(&self, from: usize, name: &str) -> Option<&'a Value> {
        let mut bodies: Vec<_> = self
            .bodies(name)
            .iter()
            .filter_map(|&(file, at)| {
                let place = &self.scope((file, at))["l"];
                let node = self.files[file]
                    .nodes
                    .get(&(place[0].as_u64()?, place[1].as_u64()?))
                    .copied()?;
                Some((
                    node,
                    self.scope((file, at)),
                    self.files[from].required.contains(&file),
                ))
            })
            .collect();
        if bodies.iter().any(|(_, _, required)| *required) {
            bodies.retain(|(_, _, required)| *required);
        } else if bodies
            .iter()
            .filter(|(_, scope, _)| !scope["sup"].is_null())
            .count()
            > 1
        {
            return None;
        }
        let last: String = name
            .rsplit("::")
            .next()?
            .chars()
            .filter(|c| *c != '_')
            .collect();
        bodies
            .into_iter()
            .min_by_key(|(node, scope, _)| {
                let path = text(&node["filePath"]);
                let stem = path
                    .rsplit('/')
                    .next()
                    .unwrap_or(path)
                    .trim_end_matches(".rb")
                    .replace('_', "");
                (
                    !stem.eq_ignore_ascii_case(&last),
                    scope["sup"].is_null(),
                    path.matches('/').count(),
                    path,
                )
            })
            .map(|(node, _, _)| node)
    }

    fn node(&self, found: Found<'a>) -> Option<&'a Value> {
        let Found::Here(file, method) = found else {
            return None;
        };
        let place = (method["l"][0].as_u64()?, method["l"][1].as_u64()?);
        self.files[file].nodes.get(&place).copied()
    }

    fn target(&self, file: usize, at: usize) -> Option<&'a Value> {
        let row = &self.files[file].facts["types"][at];
        let ty = self.ty((file, at));
        match text(&row[0]) {
            "C" => match self.constant((file, number(&row[1])), text(&row[2]))? {
                Constant::Module(name) => self.module_node(file, &name),
                Constant::Value(file, value) => {
                    let place = (value["l"][0].as_u64()?, value["l"][1].as_u64()?);
                    self.files[file].nodes.get(&place).copied()
                }
            },
            "B" | "M" => {
                let name = text(if row[0] == "B" { &row[3] } else { &row[2] });
                let found = if row[0] == "B" {
                    self.bare(
                        (file, number(&row[1])),
                        row[2] == true,
                        name,
                        row[4] == true,
                    )
                } else {
                    self.method_of(&self.ty((file, number(&row[1]))), name)
                };
                match (found, ty) {
                    (found @ Found::Here(..), _) => self.node(found),
                    (_, Ty::Instance(module)) if name == "new" => self.module_node(file, &module),
                    _ => None,
                }
            }
            "L" => {
                let place = (row[1].as_u64()?, row[2].as_u64()?);
                self.files[file].nodes.get(&place).copied()
            }
            "^" => {
                let module = self.files[file].names[number(&row[1])].as_deref()?;
                self.node(self.above(module, text(&row[3]), row[2] == true, 0))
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
            // The kernel adds a site with the suffix for each path.
            let target = self.file(path, name).filter(|_| name.ends_with(".rb"))?;
            let (own, _) = self.paths.iter().find(|(_, &file)| file == target)?;
            return file_path_hit(names, path, own);
        }
        let node = self.target(file, site["ruby"].as_u64()? as usize)?;
        if let (Some((object, _)), "method") = (name.rsplit_once('.'), text(&node["kind"])) {
            return Some(super::dynamic::received(node, object));
        }
        if name.contains("::") {
            return Some(Hit::qualified(node));
        }
        let pool = names.get(name).into_iter().flatten().copied();
        let candidates: Vec<_> = pool.filter(|n| reachable(files, path, site, n)).collect();
        let confidence = match ranking::choose(path, "ruby", site, &candidates) {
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

/// Whether the parent of a scope is a block, which is no part of a name.
fn scope_is_block(facts: &Value, scope: &Value) -> bool {
    facts["scopes"][number(&scope["p"])]["k"] == "block"
}
