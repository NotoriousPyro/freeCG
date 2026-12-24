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
//! superclass. The receiver of a call needs a known type: `self`, a constant, a
//! value made by `new`, or a value that the code of the project puts there. A
//! parameter has the types that resolved calls pass, and a container has those of
//! the values added to it. `Index::learn` collects both. A site stays unresolved
//! when no type is known, when the known types lead to several methods, when a
//! class outside the project could have the method first, and when a method has
//! two definitions.

use super::{file_path_hit, nodes, ranked, Files, Hit, Names};
use crate::files::{FastMap as HashMap, FastSet as HashSet};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

mod facts;
mod reach;
#[cfg(test)]
mod tests;
pub(crate) use facts::annotate;
use reach::Reach;

const MAX_NESTING: usize = 40;
const MAX_DEPTH: usize = 24;
/// Rounds of types that depend on the types of the round before.
const ROUNDS: usize = 6;
/// Alternatives of a value, and containers in containers.
const MAX_PARTS: usize = 8;
const MAX_INSIDE: usize = 4;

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
    /// An array written with its elements.
    Tuple(Vec<Ty>),
    /// A hash with such values.
    Hash(Box<Ty>),
    /// A text that starts like this and goes on with a computed part.
    Text(Rc<str>),
    /// Some module in this one, as `Module.const_get(name)` gives.
    Within(Name),
    Any(Vec<Ty>),
    /// Too many alternatives.
    Many,
}

/// What a round of `learn` found.
#[derive(Default, PartialEq)]
struct Learned<'a> {
    /// Parameters: file, place of the method, and slot.
    parameters: HashMap<(usize, u64, u64), HashMap<&'a str, Ty>>,
    /// Variables of a module that other code fills.
    variables: HashMap<(Name, bool), HashMap<&'a str, Ty>>,
    /// Containers in variables of a module that other code fills.
    growth: HashMap<(Name, bool), HashMap<&'a str, Ty>>,
}

/// By name, with how many lookups deep each went.
type Lookups<'a> = HashMap<Box<str>, (Found<'a>, usize)>;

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
    path: &'a str,
    facts: &'a Value,
    nodes: HashMap<(u64, u64), &'a Value>,
    names: Vec<Option<Name>>,
    /// Files that this one requires, and itself.
    required: Rc<Reach>,
}

/// A module with more bodies than this has a `Crowd`.
const CROWD: usize = 8;

/// What a module with many bodies has where, as one that is written around the classes
/// of every file. No lookup may visit all of its bodies.
#[derive(Default)]
struct Crowd<'a> {
    /// Bodies with mixins or a superclass.
    mixing: Vec<Id>,
    /// Bodies with methods or aliases of a name.
    methods: HashMap<&'a str, Vec<Id>>,
    /// Names of aliases.
    aliases: HashSet<&'a str>,
    /// Bodies with instance variables of a name.
    variables: HashMap<&'a str, Vec<Id>>,
    /// Files with their first node of it. The best place comes first.
    places: Vec<(usize, &'a Value)>,
    /// Positions in `places` by file.
    ranks: HashMap<usize, usize>,
    /// Whether several of `places` name a superclass.
    several: bool,
}

pub(super) struct Index<'a> {
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    /// Bodies of each module by full name.
    modules: HashMap<Name, Vec<Id>>,
    crowds: HashMap<Name, Crowd<'a>>,
    /// Files with methods outside of any class, by the names of the methods.
    functions: HashMap<&'a str, Vec<usize>>,
    /// Files that give modules to every test.
    suites: Vec<usize>,
    constants: HashMap<String, Vec<(usize, &'a Value)>>,
    /// Modules and the classes that include them, or that they extend.
    users: HashMap<Name, Vec<(Name, bool)>>,
    /// Classes that inherit from each class.
    below: HashMap<Name, Vec<Name>>,
    /// Modules by the module that they are written in.
    nested: HashMap<Name, Vec<Name>>,
    /// Modules that a method such as `add(mixin)` includes: file and row.
    extra: HashMap<Name, Vec<Id>>,
    learned: Learned<'a>,
    /// With whether the type is known. Before that it is unknown for its own parts.
    types: RefCell<HashMap<Id, (Ty, bool)>>,
    /// What `method` found.
    lookups: RefCell<HashMap<Name, [Lookups<'a>; 2]>>,
    /// How often an answer was one of this moment, which another time can differ.
    passing: Cell<usize>,
    /// The deepest lookup since this was set.
    deepest: Cell<usize>,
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

/// Alternatives of a value. Unknown ones say nothing about the others.
fn any(types: Vec<Ty>) -> Ty {
    let mut parts: Vec<Ty> = Vec::new();
    let mut unknown = false;
    let mut pending: Vec<Ty> = types.into_iter().rev().collect();
    while let Some(ty) = pending.pop() {
        match ty {
            Ty::Unknown => unknown = true,
            Ty::Nil => {}
            Ty::Many => return Ty::Many,
            Ty::Any(more) => pending.extend(more.into_iter().rev()),
            ty => join(&mut parts, ty),
        }
    }
    match parts.len() {
        0 if unknown => Ty::Unknown,
        0 => Ty::Nil,
        1 => parts.remove(0),
        n if n > MAX_PARTS => Ty::Many,
        _ => Ty::Any(parts),
    }
}

/// Add an alternative. Containers of one kind are one container.
fn join(parts: &mut Vec<Ty>, ty: Ty) {
    let array = |ty: &Ty| matches!(ty, Ty::Array(_) | Ty::Tuple(_));
    for part in parts.iter_mut() {
        if *part == ty {
            return;
        }
        match (&mut *part, &ty) {
            (Ty::Hash(old), Ty::Hash(new)) => {
                **old = any(vec![(**old).clone(), (**new).clone()]);
                return;
            }
            (Ty::Tuple(old), Ty::Tuple(new)) if old.len() == new.len() => {
                for (old, new) in old.iter_mut().zip(new) {
                    *old = any(vec![old.clone(), new.clone()]);
                }
                return;
            }
            (old, new) if array(old) && array(new) => {
                *part = Ty::Array(Box::new(any(vec![inner(old), inner(new)])));
                return;
            }
            _ => {}
        }
    }
    parts.push(ty);
}

/// Type of the elements of a container.
fn inner(ty: &Ty) -> Ty {
    match ty {
        Ty::Array(inner) | Ty::Hash(inner) => (**inner).clone(),
        Ty::Tuple(parts) => any(parts.clone()),
        Ty::Many => Ty::Many,
        _ => Ty::Unknown,
    }
}

/// Containers in containers have an end.
fn shallow(ty: Ty, depth: usize) -> Ty {
    if depth == 0 && matches!(ty, Ty::Array(_) | Ty::Tuple(_) | Ty::Hash(_) | Ty::Any(_)) {
        return Ty::Many;
    }
    let short = |ty: Box<Ty>| Box::new(shallow(*ty, depth - 1));
    match ty {
        Ty::Array(inner) => Ty::Array(short(inner)),
        Ty::Hash(inner) => Ty::Hash(short(inner)),
        Ty::Tuple(parts) => Ty::Tuple(parts.into_iter().map(|ty| shallow(ty, depth - 1)).collect()),
        Ty::Any(parts) => Ty::Any(parts.into_iter().map(|ty| shallow(ty, depth)).collect()),
        ty => ty,
    }
}

/// The element of a container at a position.
fn item(ty: &Ty, at: usize) -> Ty {
    match ty {
        Ty::Tuple(parts) => parts.get(at).cloned().unwrap_or(Ty::Nil),
        ty => inner(ty),
    }
}

/// Names of positional parameters, and of `*rest` from a position on.
const SLOTS: &[&str] = &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const REST: &[&str] = &["*0", "*1", "*2", "*3", "*4", "*5"];

/// A value and what a container in it gets.
fn grown(ty: Ty, more: Vec<Ty>) -> Ty {
    let hash = |ty: &Ty| matches!(ty, Ty::Hash(_));
    let array = |ty: &Ty| matches!(ty, Ty::Array(_) | Ty::Tuple(_));
    let (hashes, arrays) = (each(&ty).iter().any(hash), each(&ty).iter().any(array));
    let more = more.into_iter().flat_map(|ty| each(&ty).to_vec());
    let more = more.filter(|ty| hash(ty) && hashes || array(ty) && arrays);
    any(std::iter::once(ty).chain(more).collect())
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
            paths: HashMap::default(),
            modules: HashMap::default(),
            crowds: HashMap::default(),
            functions: HashMap::default(),
            suites: Vec::new(),
            constants: HashMap::default(),
            users: HashMap::default(),
            below: HashMap::default(),
            nested: HashMap::default(),
            extra: HashMap::default(),
            learned: Learned::default(),
            types: RefCell::default(),
            lookups: RefCell::default(),
            passing: Cell::new(0),
            deepest: Cell::new(0),
            nesting: Cell::new(0),
        };
        for (path, file) in all.iter().filter(|(_, file)| file["ruby"].is_object()) {
            index.paths.insert(path, index.files.len());
            let mut places = HashMap::default();
            for node in
                nodes(file).filter(|n| !matches!(n["kind"].as_str(), Some("file" | "import")))
            {
                if let Some(place) = node["startLine"].as_u64().zip(node["startColumn"].as_u64()) {
                    places.entry(place).or_insert(node);
                }
            }
            index.files.push(File {
                path,
                facts: &file["ruby"],
                nodes: places,
                names: Vec::new(),
                required: Rc::default(),
            });
        }
        // `class A::B` needs the place of `A`, which the first round finds.
        for round in 0..2 {
            let mut modules: HashMap<Name, Vec<Id>> = HashMap::default();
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
        index.find_functions();
        index.crowds = index.crowded();
        let mut users: HashMap<Name, Vec<(Name, bool)>> = HashMap::default();
        let mut hooks = Vec::new();
        let mut known = HashSet::default();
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
                        if known.insert((name.clone(), entry.clone())) {
                            users.entry(name).or_default().push(entry);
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
        let mut below: HashMap<Name, Vec<Name>> = HashMap::default();
        let mut known = HashSet::default();
        for name in index
            .files
            .iter()
            .flat_map(|file| file.names.iter().flatten())
        {
            if let Some(Some(base)) = index.superclass(name) {
                if known.insert((base.clone(), name.clone())) {
                    below.entry(base).or_default().push(name.clone());
                }
            }
        }
        index.below = below;
        let mut nested: HashMap<Name, Vec<Name>> = HashMap::default();
        for name in index.modules.keys().filter(|name| !name.contains('#')) {
            if let Some((outer, _)) = name.rsplit_once("::") {
                nested.entry(outer.into()).or_default().push(name.clone());
            }
        }
        for list in nested.values_mut() {
            list.sort_unstable();
        }
        index.nested = nested;
        index.forget();
        index.extra = index.mixed();
        index.forget();
        for _ in 0..ROUNDS {
            let learned = index.learn();
            index.forget();
            if learned == index.learned {
                break;
            }
            index.learned = learned;
        }
        index
    }

    /// Calls of methods that include their parameter.
    fn mixed(&self) -> HashMap<Name, Vec<Id>> {
        let mut names = HashSet::default();
        for scope in self
            .files
            .iter()
            .flat_map(|file| rows(&file.facts["scopes"]))
        {
            for (name, method) in scope["s"].as_object().into_iter().flatten() {
                if method["mix"].is_array() {
                    names.insert(name);
                }
            }
        }
        let mut extra: HashMap<Name, Vec<Id>> = HashMap::default();
        for (file, own) in self.files.iter().enumerate().filter(|_| !names.is_empty()) {
            for call in rows(&own.facts["calls"]) {
                let row = &own.facts["types"][number(&call[0])];
                if row[0] != "M" || !names.contains(text(&row[2])) {
                    continue;
                }
                let Some((_, method, Ty::Module(module))) = self.callee((file, number(&call[0])))
                else {
                    continue;
                };
                for slot in rows(&method["mix"]) {
                    let row = text(slot)
                        .parse()
                        .map_or(0, |at: usize| number(&call[1][at]));
                    if let Ty::Module(_) = self.ty((file, row)) {
                        extra.entry(module.clone()).or_default().push((file, row));
                    }
                }
            }
        }
        extra
    }

    /// Types of parameters by the arguments of the calls that lead to a method, and
    /// types of variables by what is put into them from outside.
    fn learn(&self) -> Learned<'a> {
        let mut parameters: HashMap<_, HashMap<&str, Vec<Ty>>> = HashMap::default();
        let mut variables: HashMap<_, HashMap<&str, Vec<Ty>>> = HashMap::default();
        let mut growth: HashMap<_, HashMap<&str, Vec<Ty>>> = HashMap::default();
        for (file, own) in self.files.iter().enumerate() {
            for call in rows(&own.facts["calls"]) {
                let at = number(&call[0]);
                let given: Vec<_> = rows(&call[1]).map(|n| self.ty((file, number(n)))).collect();
                let named: Vec<_> = rows(&call[2])
                    .map(|n| (text(&n[0]), self.ty((file, number(&n[1])))))
                    .collect();
                let useful = |ty: &Ty| !matches!(ty, Ty::Unknown | Ty::Nil);
                if !given.iter().chain(named.iter().map(|n| &n.1)).any(useful) {
                    continue;
                }
                for (file, method) in self.callees((file, at)) {
                    let Some(place) = method["l"][0].as_u64().zip(method["l"][1].as_u64()) else {
                        continue;
                    };
                    let slots = parameters.entry((file, place.0, place.1)).or_default();
                    for (at, ty) in given.iter().enumerate().filter(|(_, ty)| useful(ty)) {
                        if let Some(slot) = SLOTS.get(at) {
                            slots.entry(slot).or_default().push(ty.clone());
                        }
                        for slot in REST.iter().take(at + 1) {
                            let list = Ty::Array(Box::new(ty.clone()));
                            slots.entry(slot).or_default().push(list);
                        }
                    }
                    let mut loose = Vec::new();
                    for (name, ty) in &named {
                        if rows(&method["k"]).any(|own| own == name) {
                            slots.entry(name).or_default().push(ty.clone());
                        } else {
                            loose.push(ty.clone());
                        }
                    }
                    if let Some(slot) = SLOTS.get(given.len()).filter(|_| !loose.is_empty()) {
                        let ty = Ty::Hash(Box::new(any(loose)));
                        slots.entry(slot).or_default().push(ty);
                    }
                }
            }
            for grown in rows(&own.facts["grow"]) {
                let value = self.ty((file, number(&grown[2])));
                if matches!(value, Ty::Unknown | Ty::Nil) {
                    continue;
                }
                for ty in each(&self.ty((file, number(&grown[0])))) {
                    let Some((module, single, name)) = self.attribute(ty, text(&grown[1])) else {
                        continue;
                    };
                    let all = if grown[3] == true {
                        &mut growth
                    } else {
                        &mut variables
                    };
                    let list = all.entry((module, single)).or_default();
                    list.entry(name).or_default().push(value.clone());
                }
            }
        }
        fn joined<K: std::hash::Hash + Eq>(
            all: HashMap<K, HashMap<&str, Vec<Ty>>>,
        ) -> HashMap<K, HashMap<&str, Ty>> {
            let one = |types| shallow(any(types), MAX_INSIDE);
            let list = |own: HashMap<_, _>| own.into_iter().map(|(k, v)| (k, one(v))).collect();
            all.into_iter().map(|(key, own)| (key, list(own))).collect()
        }
        Learned {
            parameters: joined(parameters),
            variables: joined(variables),
            growth: joined(growth),
        }
    }

    /// The variable that an attribute of an object reads: its module and name.
    fn attribute(&self, object: &Ty, name: &str) -> Option<(Name, bool, &'a str)> {
        let Found::Here(file, method) = self.method_of(object, name) else {
            return None;
        };
        let row = &self.files[file].facts["types"][number(&method["t"])];
        if row[0] != "I" {
            return None;
        }
        let module = self.files[file].names[number(&row[1])].clone()?;
        Some((module, row[2] == true, text(&row[3])))
    }

    /// Methods that get the arguments of a call.
    fn callees(&self, (file, at): Id) -> Vec<(usize, &'a Value)> {
        let row = &self.files[file].facts["types"][at];
        if row[0] != "$" {
            let Some((file, method, object)) = self.callee((file, at)) else {
                return Vec::new();
            };
            let mut found = vec![(file, method)];
            // The object can be of a class below with a method of its own.
            let name = match text(&row[0]) {
                "^" => return found,
                "B" => text(&row[3]),
                _ => text(&row[2]),
            };
            let (class, single) = match &object {
                Ty::Instance(class) => (class, false),
                Ty::Module(class) => (class, true),
                _ => return found,
            };
            let name = if name == "new" && !single {
                "initialize"
            } else {
                name
            };
            self.overrides(class, name, single, 0, &mut found);
            return found;
        }
        // A computed name such as `"convert_#{type}"`.
        let Ty::Text(head) = self.ty((file, number(&row[2]))) else {
            return Vec::new();
        };
        let mut found: Vec<(usize, &Value)> = Vec::new();
        for ty in each(&self.ty((file, number(&row[1])))) {
            let (Ty::Instance(module) | Ty::Module(module)) = ty else {
                continue;
            };
            let single = matches!(ty, Ty::Module(_));
            for name in self.names_in(module, &head, single) {
                if let Found::Here(file, method) = self.method_of(ty, name) {
                    found.push((file, method));
                }
            }
        }
        found
    }

    /// Methods of that name in the classes below.
    fn overrides(
        &self,
        class: &str,
        name: &str,
        single: bool,
        depth: usize,
        found: &mut Vec<(usize, &'a Value)>,
    ) {
        for below in self
            .below
            .get(class)
            .into_iter()
            .flatten()
            .filter(|_| depth < 5)
        {
            if let Found::Here(file, method) = self.own(below, name, single, 0) {
                if !found.iter().any(|(_, known)| std::ptr::eq(*known, method)) {
                    found.push((file, method));
                }
            }
            self.overrides(below, name, single, depth + 1, found);
        }
    }

    /// Methods of a class whose name starts like this.
    fn names_in(&self, module: &Name, head: &str, single: bool) -> Vec<&'a str> {
        let mut names = Vec::new();
        let mut pending = vec![module.clone()];
        let mut seen = HashSet::default();
        while let Some(module) = pending.pop() {
            if !seen.insert(module.clone()) {
                continue;
            }
            for &id in self.bodies(&module) {
                let list = self.scope(id)[if single { "s" } else { "m" }].as_object();
                names.extend(
                    list.into_iter()
                        .flatten()
                        .map(|(name, _)| name)
                        .filter(|name| name.starts_with(head)),
                );
            }
            pending.extend(self.ancestors(&module).into_iter().flatten());
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The method that a call runs, with the object. `new` runs `initialize`.
    fn callee(&self, (file, at): Id) -> Option<(usize, &'a Value, Ty)> {
        let own = &self.files[file];
        let row = &own.facts["types"][at];
        let (found, object, name) = match text(&row[0]) {
            "B" => {
                let scope = (file, number(&row[1]));
                let object = self.me(scope, row[2] == true);
                (self.bare(scope, row), object, text(&row[3]))
            }
            "M" => {
                let object = self.ty((file, number(&row[1])));
                let name = text(&row[2]);
                (self.method_of(&object, name), object, name)
            }
            "^" => {
                let scope = (file, number(&row[1]));
                let single = row[2] == true;
                let module = own.names[scope.1].as_deref()?;
                let found = self.above(module, text(&row[3]), single, 0);
                (found, self.me(scope, single), "")
            }
            _ => return None,
        };
        match (found, object) {
            (Found::Here(file, method), object) => Some((file, method, object)),
            (_, Ty::Module(module)) if name == "new" => {
                match self.method(&module, "initialize", false, 0) {
                    Found::Here(file, method) => Some((file, method, Ty::Instance(module))),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `self` in the block of a call, if the method runs it in another object.
    fn within(&self, id: Id, depth: usize) -> Option<Ty> {
        if depth > 4 {
            return None;
        }
        let (file, method, object) = self.callee(id)?;
        let row = |n: &Value| (file, number(n));
        rows(&method["b"]).find_map(|pass| {
            if pass[0] == "pass" {
                return self.within(row(&pass[1]), depth + 1);
            }
            let own = &self.files[file].facts["types"][number(&pass[1])];
            let ty = if own[0] == "self" {
                object.clone()
            } else {
                self.ty(row(&pass[1]))
            };
            matches!(ty, Ty::Instance(_) | Ty::Module(_)).then_some(ty)
        })
    }

    fn me(&self, (file, scope): Id, single: bool) -> Ty {
        let own = &self.files[file];
        match own.names[scope].clone() {
            Some(name) if own.facts["scopes"][scope]["k"] != "block" => {
                if single {
                    Ty::Module(name)
                } else {
                    Ty::Instance(name)
                }
            }
            _ => Ty::Unknown,
        }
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
        for (file, required) in self.files.iter_mut().zip(reach::all(&direct)) {
            file.required = required;
        }
    }

    fn find_functions(&mut self) {
        for (at, file) in self.files.iter().enumerate() {
            if rows(&file.facts["suite"]).next().is_some() {
                self.suites.push(at);
            }
            let top = &file.facts["scopes"][0];
            let methods = top["m"].as_object().into_iter().flatten();
            let aliases = rows(&top["al"]).map(|pair| text(&pair[0]));
            for name in methods.map(|(name, _)| name).chain(aliases) {
                let list = self.functions.entry(name).or_default();
                if list.last() != Some(&at) {
                    list.push(at);
                }
            }
        }
    }

    fn crowded(&self) -> HashMap<Name, Crowd<'a>> {
        fn note<'a>(all: &mut HashMap<&'a str, Vec<Id>>, name: &'a str, id: Id) {
            let list = all.entry(name).or_default();
            if list.last() != Some(&id) {
                list.push(id);
            }
        }
        let crowded = self.modules.iter().filter(|(_, ids)| ids.len() > CROWD);
        let crowd = |(name, ids): (&Name, &Vec<Id>)| {
            let mut crowd = Crowd::default();
            for &id in ids {
                let scope = self.scope(id);
                let mixes = |key: &&str| !scope[*key].is_null();
                if ["inc", "pre", "ext", "hook", "sup"].iter().any(mixes) {
                    crowd.mixing.push(id);
                }
                for key in ["m", "s"] {
                    for (name, _) in scope[key].as_object().into_iter().flatten() {
                        note(&mut crowd.methods, name, id);
                    }
                }
                for key in ["al", "sal"] {
                    for pair in rows(&scope[key]) {
                        note(&mut crowd.methods, text(&pair[0]), id);
                        crowd.aliases.insert(text(&pair[0]));
                    }
                }
                for key in ["iv", "siv", "ig", "sig"] {
                    for (name, _) in scope[key].as_object().into_iter().flatten() {
                        note(&mut crowd.variables, name, id);
                    }
                }
            }
            let mut places = self.places(name);
            crowd.several = several(&places);
            // Equal ones keep their order, so the first is what `min_by_key` finds.
            places.sort_by_cached_key(|place| fit(name, place));
            for (file, node, _) in places {
                if !crowd.ranks.contains_key(&file) {
                    crowd.ranks.insert(file, crowd.places.len());
                    crowd.places.push((file, node));
                }
            }
            (name.clone(), crowd)
        };
        crowded.map(crowd).collect()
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

    /// Bodies with mixins or a superclass, and maybe others.
    fn mixing(&self, name: &str) -> &[Id] {
        let crowd = self.crowds.get(name);
        crowd.map_or_else(|| self.bodies(name), |crowd| &crowd.mixing)
    }

    /// Bodies with methods or aliases of a name, and maybe others.
    fn defining(&self, module: &str, name: &str) -> &[Id] {
        match self.crowds.get(module) {
            Some(crowd) => crowd.methods.get(name).map_or(&[], Vec::as_slice),
            None => self.bodies(module),
        }
    }

    /// Bodies with instance variables of a name, and maybe others.
    fn assigning(&self, module: &str, name: &str) -> &[Id] {
        match self.crowds.get(module) {
            Some(crowd) => crowd.variables.get(name).map_or(&[], Vec::as_slice),
            None => self.bodies(module),
        }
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
        for &id in self.mixing(module).iter().rev() {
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
            .mixing(module)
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
        // What an alias means can decide a type in a cycle, so each has its turn.
        let crowd = self.crowds.get(module);
        let plain = crowd.is_some_and(|crowd| !crowd.aliases.contains(name));
        for &id in self.defining(module, name) {
            if plain && matches!(found, Found::Open) {
                break;
            }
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
                } else {
                    self.passed();
                }
            }
        }
        found
    }

    /// Types and lookups are out of date.
    fn forget(&self) {
        self.types.take();
        self.lookups.take();
    }

    /// An answer that holds only for the moment.
    fn passed(&self) {
        self.passing.set(self.passing.get() + 1);
    }

    /// Follow the method order of an instance, or of the module itself. An answer is kept
    /// if asking again would give the same: all types that it met are known, and it is not
    /// from a limit.
    fn method(&self, module: &str, name: &str, single: bool, depth: usize) -> Found<'a> {
        if depth > MAX_DEPTH {
            self.passed();
            return Found::Open;
        }
        if let Some(known) = self.lookups.borrow().get(module) {
            if let Some((found, height)) = known[usize::from(single)].get(name) {
                if depth + height <= MAX_DEPTH {
                    self.deepest.set(self.deepest.get().max(depth + height));
                    return found.clone();
                }
            }
        }
        let (passing, deepest) = (self.passing.get(), self.deepest.replace(depth));
        let found = self.find_method(module, name, single, depth);
        let reached = self.deepest.get();
        self.deepest.set(deepest.max(reached));
        if passing == self.passing.get() {
            let mut all = self.lookups.borrow_mut();
            if !all.contains_key(module) {
                all.insert(module.into(), Default::default());
            }
            if let Some(own) = all.get_mut(module) {
                own[usize::from(single)].insert(name.into(), (found.clone(), reached - depth));
            }
        }
        found
    }

    fn find_method(&self, module: &str, name: &str, single: bool, depth: usize) -> Found<'a> {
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
        for &id in self.mixing(module).iter().rev() {
            for row in rows(&self.scope(id)[if single { "ext" } else { "inc" }]).rev() {
                mixed.push((id, number(row), false));
            }
            // An included module can extend the class with another one.
            for row in rows(&self.scope(id)["inc"]).rev().filter(|_| single) {
                mixed.push((id, number(row), true));
            }
        }
        if let Some(list) = self.extra.get(module).filter(|_| !single) {
            // The order of the calls is unknown, so only one of them may have it.
            let mut only = Found::Missing;
            for &id in list {
                let Ty::Module(mixin) = self.ty(id) else {
                    continue;
                };
                match (&only, self.method(&mixin, name, false, depth + 1)) {
                    (_, Found::Missing) => {}
                    (Found::Missing, found) => only = found,
                    (Found::Here(_, a), Found::Here(_, b)) if std::ptr::eq(*a, b) => {}
                    _ => return Found::Open,
                }
            }
            if !matches!(only, Found::Missing) {
                return only;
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
                for &body in self.mixing(&mixin) {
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
                let base = self.mixing(module).iter().find_map(|&id| {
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
    fn bare(&self, (file, at): Id, row: &Value) -> Found<'a> {
        let (single, name, inside) = (row[2] == true, text(&row[3]), row[4] == true);
        let own = &self.files[file];
        let mut context = number(&row[5]);
        while context != 0 {
            let around = &own.facts["types"][context];
            if let Some(object) = self.within((file, number(&around[1])), 0) {
                return match self.method_of(&object, name) {
                    Found::Missing => self.function(file, name),
                    found => found,
                };
            }
            context = number(&around[2]);
        }
        let mut block = at;
        while own.facts["scopes"][block]["k"] == "block" {
            let scope = &own.facts["scopes"][block];
            if let Some(row) = scope["of"].as_u64() {
                if let object @ (Ty::Instance(_) | Ty::Module(_)) = self.ty((file, row as usize)) {
                    match self.method_of(&object, name) {
                        Found::Missing => {}
                        found => return found,
                    }
                }
                break;
            }
            block = number(&scope["p"]);
        }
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
            if missing && !single && !OBJECT.contains(&name) {
                match self.in_below(module, name, 0) {
                    Found::Missing => {}
                    found => return found,
                }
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
        match self.function(file, name) {
            Found::Missing if inside || own.facts["scopes"][at]["k"] == "block" => {
                self.in_suite(file, name)
            }
            found => found,
        }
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

    /// The only method of that name in the classes below.
    fn in_below(&self, class: &str, name: &str, depth: usize) -> Found<'a> {
        let mut only = Found::Missing;
        for below in self.below.get(class).into_iter().flatten() {
            let found = match self.own(below, name, false, 0) {
                Found::Missing if depth < 4 => self.in_below(below, name, depth + 1),
                found => found,
            };
            match (&only, found) {
                (_, Found::Missing) => {}
                (Found::Missing, found @ Found::Here(..)) => only = found,
                (Found::Here(_, a), Found::Here(_, b)) if std::ptr::eq(*a, b) => {}
                _ => return Found::Open,
            }
        }
        only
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

    /// The only method of that name that the classes in a module have themselves.
    fn in_nested(&self, module: &str, name: &str) -> Found<'a> {
        let mut only = Found::Missing;
        for nested in self.nested.get(module).into_iter().flatten() {
            match (&only, self.method(nested, name, true, 0)) {
                (_, Found::Missing) => {}
                (Found::Missing, found @ Found::Here(..)) => only = found,
                (Found::Here(_, a), Found::Here(_, b)) if std::ptr::eq(*a, b) => {}
                _ => return Found::Open,
            }
        }
        only
    }

    /// Method of the modules that the configuration of RSpec includes into every test.
    fn in_suite(&self, from: usize, name: &str) -> Found<'a> {
        let mut only = Found::Missing;
        let required = &self.files[from].required;
        for &file in self.suites.iter().filter(|file| required.contains(**file)) {
            for row in rows(&self.files[file].facts["suite"]) {
                let Ty::Module(module) = self.ty((file, number(row))) else {
                    continue;
                };
                match (&only, self.method(&module, name, false, 0)) {
                    (_, Found::Missing) => {}
                    (Found::Missing, found) => only = found,
                    (Found::Here(_, a), Found::Here(_, b)) if std::ptr::eq(*a, b) => {}
                    _ => return Found::Open,
                }
            }
        }
        only
    }

    /// Methods outside of any class, in this file or one that it requires.
    fn function(&self, file: usize, name: &str) -> Found<'a> {
        let mut found = Found::Missing;
        let required = &self.files[file].required;
        let with = self.functions.get(name).map_or(&[][..], Vec::as_slice);
        // Whichever are fewer. Their order does not matter.
        let (mut a, mut b) = (None, None);
        if with.len() <= required.len() {
            a = Some(with.iter().copied().filter(|file| required.contains(*file)));
        } else {
            b = Some(required.iter());
        }
        let here = a.iter_mut().flatten().chain(b.iter_mut().flatten());
        for file in here {
            let top = &self.files[file].facts["scopes"][0];
            let alias = rows(&top["al"]).find(|pair| pair[0] == name);
            let name = alias.map_or(name, |pair| text(&pair[1]));
            if let Some(method) = top["m"].get(name) {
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
                    Found::Missing if !OBJECT.contains(&name) => {
                        match self.in_users(module, name, 0) {
                            Found::Missing => self.in_below(module, name, 0),
                            found => found,
                        }
                    }
                    found => found,
                },
                Ty::Host(module) => self.in_hosts(module, name),
                Ty::Module(module) => self.method(module, name, true, 0),
                Ty::Within(module) => self.in_nested(module, name),
                Ty::Array(_) | Ty::Tuple(_) | Ty::Hash(_) => {
                    // The project can add methods to these.
                    let class = if matches!(part, Ty::Hash(_)) {
                        "Hash"
                    } else {
                        "Array"
                    };
                    match self.own(class, name, false, 0) {
                        Found::Missing => Found::Open,
                        found => found,
                    }
                }
                _ => Found::Open,
            };
            match (&result, found) {
                (Found::Missing, Found::Here(file, method)) => result = Found::Here(file, method),
                (Found::Here(_, method), Found::Here(_, again)) if std::ptr::eq(*method, again) => {
                }
                // This alternative would fail, or a library has the method.
                (_, Found::Missing) => {}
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
        if let Some((ty, known)) = self.types.borrow().get(&id) {
            if !known {
                self.passed();
            }
            return ty.clone();
        }
        if self.nesting.get() >= MAX_NESTING {
            self.passed();
            return Ty::Unknown;
        }
        // A type that needs itself is unknown for the inner use.
        self.types.borrow_mut().insert(id, (Ty::Unknown, false));
        self.nesting.set(self.nesting.get() + 1);
        let ty = self.compute(id);
        self.nesting.set(self.nesting.get() - 1);
        self.types.borrow_mut().insert(id, (ty.clone(), true));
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
        let me = |scope: usize, single: &Value| self.me((file, scope), single == true);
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
            "U" => {
                let types: Vec<_> = rows(&row[1]).map(|n| self.ty((file, number(n)))).collect();
                if types.contains(&Ty::Unknown) {
                    return Ty::Unknown;
                }
                any(types)
            }
            "G" => shallow(grown(part(1), vec![part(2)]), MAX_INSIDE),
            "-" => {
                let (all, without) = (part(1), part(2));
                let left = each(&all).iter().filter(|ty| **ty != without).cloned();
                let left: Vec<_> = left.collect();
                if left.is_empty() {
                    Ty::Unknown
                } else {
                    any(left)
                }
            }
            "A" => shallow(Ty::Array(Box::new(part(1))), MAX_INSIDE),
            "H" => shallow(Ty::Hash(Box::new(part(1))), MAX_INSIDE),
            "T" => {
                let parts = rows(&row[1]).map(|n| self.ty((file, number(n)))).collect();
                shallow(Ty::Tuple(parts), MAX_INSIDE)
            }
            "+" => match part(1) {
                ty @ (Ty::Array(_) | Ty::Tuple(_)) => Ty::Array(Box::new(inner(&ty))),
                _ => Ty::Unknown,
            },
            "S" => match self.modules.get_key_value(text(&row[1])) {
                Some((name, _)) => Ty::Instance(name.clone()),
                None => Ty::Text(text(&row[2]).trim_start_matches(':').into()),
            },
            "E" => any(each(&part(1)).iter().map(|ty| self.element(ty)).collect()),
            "#" => {
                let at = number(&row[2]);
                any(each(&part(1))
                    .iter()
                    .map(|ty| match ty {
                        Ty::Instance(_) => self.call(ty, "[]"),
                        ty => item(ty, at),
                    })
                    .collect())
            }
            "&" => {
                let (at, several) = (number(&row[2]), row[3] == true);
                any(each(&part(1))
                    .iter()
                    .map(|ty| match (ty, several) {
                        (Ty::Hash(inner), true) if at == 1 => (**inner).clone(),
                        (Ty::Hash(_), _) => Ty::Unknown,
                        (_, true) => match self.element(ty) {
                            ty @ (Ty::Array(_) | Ty::Tuple(_)) => item(&ty, at),
                            ty if at == 0 => ty,
                            _ => Ty::Unknown,
                        },
                        _ => self.element(ty),
                    })
                    .collect())
            }
            "P" => {
                let place = (
                    file,
                    row[1].as_u64().unwrap_or(0),
                    row[2].as_u64().unwrap_or(0),
                );
                let known = self.learned.parameters.get(&place);
                let known = known.and_then(|own| own.get(text(&row[3]))).cloned();
                any(vec![known.unwrap_or(Ty::Unknown), part(4)])
            }
            "Y" => {
                let Some((file, method, _)) = self.callee((file, number(&row[1]))) else {
                    return Ty::Unknown;
                };
                let given = rows(&method["y"]).map(|given| &given[number(&row[2])]);
                any(given.map(|n| self.ty((file, number(n)))).collect())
            }
            "I" => self.variable((file, number(&row[1])), row[2] == true, text(&row[3])),
            "B" => {
                let scope = (file, number(&row[1]));
                let object = me(scope.1, &row[2]);
                match (text(&row[3]), self.bare(scope, row)) {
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
                    .map(|ty| self.call(ty, name))
                    .collect())
            }
            _ => Ty::Unknown,
        }
    }

    /// Elements of a container, or what `each` of a class yields.
    fn element(&self, ty: &Ty) -> Ty {
        let Ty::Instance(module) = ty else {
            return inner(ty);
        };
        match self.method(module, "each", false, 0) {
            Found::Here(file, method) => {
                let given = rows(&method["y"]).map(|given| self.ty((file, number(&given[0]))));
                let types: Vec<_> = given.collect();
                if types.is_empty() {
                    Ty::Unknown
                } else {
                    any(types)
                }
            }
            _ => Ty::Unknown,
        }
    }

    /// Result of `ty.name(...)`.
    fn call(&self, ty: &Ty, name: &str) -> Ty {
        match (self.method_of(ty, name), ty) {
            (found @ Found::Here(..), _) => self.result(found, ty),
            (_, Ty::Module(module)) if name == "new" => Ty::Instance(module.clone()),
            // Hash, Array and Struct make objects with `[]` too.
            (Found::Open, Ty::Module(module)) if name == "[]" => Ty::Instance(module.clone()),
            (_, Ty::Module(module)) if name == "const_get" => Ty::Within(module.clone()),
            (_, Ty::Instance(module)) if name == "class" => self.class_of(module),
            (_, Ty::Array(_) | Ty::Tuple(_)) => match name {
                "first" | "last" | "pop" | "shift" | "[]" | "find" | "detect" | "sample"
                | "min_by" | "max_by" | "fetch" | "at" | "delete_at" | "slice" | "dig" | "min"
                | "max" => inner(ty),
                "freeze" | "dup" | "clone" | "to_a" | "each" | "itself" => ty.clone(),
                "select" | "reject" | "sort_by" | "reverse" | "compact" | "uniq" | "filter"
                | "sort" | "take" | "drop" | "+" | "-" | "|" | "&" | "<<" | "push" | "concat"
                | "unshift" | "find_all" | "take_while" | "drop_while" | "select!" | "reject!"
                | "compact!" | "uniq!" | "sort!" | "shuffle" | "rotate" | "to_set"
                | "reverse_each" | "each_with_index" => Ty::Array(Box::new(inner(ty))),
                _ => Ty::Unknown,
            },
            (_, Ty::Hash(_)) => match name {
                "[]" | "fetch" | "delete" | "dig" => inner(ty),
                "values" | "values_at" | "fetch_values" => Ty::Array(Box::new(inner(ty))),
                "freeze" | "dup" | "clone" | "merge" | "merge!" | "update" | "select"
                | "reject" | "filter" | "compact" | "slice" | "except" | "to_h" | "each"
                | "itself" => ty.clone(),
                _ => Ty::Unknown,
            },
            (_, Ty::Text(_)) if matches!(name, "to_sym" | "to_s" | "intern" | "freeze") => {
                ty.clone()
            }
            (_, Ty::Instance(_) | Ty::Module(_))
                if matches!(name, "freeze" | "dup" | "clone" | "tap" | "itself") =>
            {
                ty.clone()
            }
            _ => Ty::Unknown,
        }
    }

    /// Every assignment in the bodies of the module and its superclasses, and what
    /// other code puts into the variable.
    fn variable(&self, (file, at): Id, single: bool, name: &str) -> Ty {
        let list = if single { "siv" } else { "iv" };
        let more = if single { "sig" } else { "ig" };
        let (mut types, mut gets) = (Vec::new(), Vec::new());
        // Blocks as in tests see the variables of the blocks around.
        let mut block = Some(at);
        while let Some(at) = block {
            let scope = self.scope((file, at));
            if scope["k"] != "block" && at != 0 {
                break;
            }
            types.extend(rows(&scope[list][name]).map(|row| self.ty((file, number(row)))));
            gets.extend(rows(&scope[more][name]).map(|row| self.ty((file, number(row)))));
            block = scope["p"].as_u64().map(|p| p as usize);
        }
        if types.is_empty() {
            if let Some(module) = self.files[file].names[at].clone() {
                self.assigned(&module, single, name, 0, &mut types, &mut gets);
            }
        }
        // Without an assignment the value comes from elsewhere.
        if types.is_empty() {
            Ty::Unknown
        } else {
            shallow(grown(any(types), gets), MAX_INSIDE)
        }
    }

    fn assigned(
        &self,
        module: &Name,
        single: bool,
        name: &str,
        depth: usize,
        types: &mut Vec<Ty>,
        gets: &mut Vec<Ty>,
    ) {
        let list = if single { "siv" } else { "iv" };
        let more = if single { "sig" } else { "ig" };
        let mut next = Some(module.clone());
        for _ in 0..MAX_DEPTH {
            let Some(module) = next else { break };
            for &id in self.assigning(&module, name) {
                types.extend(
                    rows(&self.scope(id)[list][name]).map(|row| self.ty((id.0, number(row)))),
                );
                gets.extend(
                    rows(&self.scope(id)[more][name]).map(|row| self.ty((id.0, number(row)))),
                );
            }
            let key = (module.clone(), single);
            if let Some(own) = self.learned.variables.get(&key) {
                types.extend(own.get(name).cloned());
            }
            if let Some(own) = self.learned.growth.get(&key) {
                gets.extend(own.get(name).cloned());
            }
            next = self.superclass(&module).flatten();
        }
        if single || depth > 2 {
            return;
        }
        // A module works on the variables of the classes that include it.
        let users = self.users.get(module).into_iter().flatten();
        for (user, _) in users.filter(|(_, single)| !single) {
            self.assigned(user, false, name, depth + 1, types, gets);
        }
        if types.is_empty() {
            for below in self.below.get(module).into_iter().flatten() {
                self.assigned(below, false, name, depth + 1, types, gets);
            }
        }
    }

    // Sites

    /// The bodies of a module that have a node: file, node and facts.
    fn places(&self, name: &str) -> Vec<Place<'a>> {
        let place = |&(file, at): &Id| {
            let scope = self.scope((file, at));
            let place = (scope["l"][0].as_u64()?, scope["l"][1].as_u64()?);
            Some((file, *self.files[file].nodes.get(&place)?, scope))
        };
        self.bodies(name).iter().filter_map(place).collect()
    }

    /// Of several bodies of a module, the one in the file named after it. Files
    /// that `from` requires come first, because others can be of another program.
    fn module_node(&self, from: usize, name: &str) -> Option<&'a Value> {
        let required = &self.files[from].required;
        if let Some(crowd) = self.crowds.get(name) {
            let first = if required.len() < crowd.places.len() {
                let ranks = required.iter().filter_map(|file| crowd.ranks.get(&file));
                ranks.min().map(|&rank| &crowd.places[rank])
            } else {
                let mut places = crowd.places.iter();
                places.find(|(file, _)| required.contains(*file))
            };
            let any = || crowd.places.first().filter(|_| !crowd.several);
            return first.or_else(any).map(|(_, node)| *node);
        }
        let mut bodies = self.places(name);
        if bodies.iter().any(|(file, ..)| required.contains(*file)) {
            bodies.retain(|(file, ..)| required.contains(*file));
        } else if several(&bodies) {
            return None;
        }
        let best = bodies.into_iter().min_by_key(|place| fit(name, place));
        best.map(|(_, node, _)| node)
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
                    self.bare((file, number(&row[1])), row)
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
            return file_path_hit(names, path, self.files[target].path);
        }
        let node = self.target(file, site["ruby"].as_u64()? as usize)?;
        if let (Some((object, _)), "method") = (name.rsplit_once('.'), text(&node["kind"])) {
            return Some(super::dynamic::received(node, object));
        }
        if name.contains("::") {
            return Some(Hit::qualified(node));
        }
        let confidence = match ranked(names, files, path, "ruby", site, name) {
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

/// A body with a node: file, node and facts.
type Place<'a> = (usize, &'a Value, &'a Value);

/// Whether several bodies name a superclass.
fn several(places: &[Place<'_>]) -> bool {
    let with = places
        .iter()
        .filter(|(_, _, scope)| !scope["sup"].is_null());
    with.count() > 1
}

/// How well a place fits the name of a module. The least fits best.
fn fit<'a>(name: &str, (_, node, scope): &Place<'a>) -> (bool, bool, usize, &'a str) {
    let last = name.rsplit("::").next().unwrap_or(name).replace('_', "");
    let path = text(&node["filePath"]);
    let stem = path.rsplit('/').next().unwrap_or(path);
    let stem = stem.trim_end_matches(".rb").replace('_', "");
    (
        !stem.eq_ignore_ascii_case(&last),
        scope["sup"].is_null(),
        path.matches('/').count(),
        path,
    )
}

/// Whether the parent of a scope is a block, which is no part of a name.
fn scope_is_block(facts: &Value, scope: &Value) -> bool {
    facts["scopes"][number(&scope["p"])]["k"] == "block"
}
