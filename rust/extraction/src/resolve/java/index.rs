// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types, supertypes, members and names of all JVM sources in a snapshot.

use super::facts::{Facts, Import, Member, Row, Scope, Type};
use crate::jars::Sort;
use crate::value::Value;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// (file, entry) in one of the tables of a file.
pub(super) type Id = (usize, usize);

/// Limits nested evaluation, which uses the stack.
const MAX_NESTING: usize = 60;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Ty {
    Unknown,
    Null,
    /// `int` and friends, also `void`.
    Primitive(String),
    Own(Id, Vec<Ty>),
    /// A type without a declaration in the snapshot or the library tables.
    External(String),
    /// Type parameter of a scope.
    Param(Id, String),
    /// Type parameter of a called method that is not inferred yet.
    Open(Id, String),
    Array(Box<Ty>),
    /// Receiver, parameters and result.
    Function(Option<Box<Ty>>, Vec<Ty>, Box<Ty>),
    All(Vec<Ty>),
}

/// What a name or a qualified name denotes.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Den {
    Nothing,
    Value(Ty),
    Type(Ty),
    Package(String),
}

/// Values of type parameters.
pub(super) type Binding = Vec<(Ty, Ty)>;

/// A member as seen through one type.
#[derive(Clone, Debug)]
pub(super) struct Found {
    pub member: Id,
    /// Class that declares it. None at the top level.
    pub owner: Option<Id>,
    pub binding: Binding,
}

pub(super) struct Lineage {
    /// The type and its supertypes, in terms of its own type parameters.
    pub types: Vec<(Id, Vec<Ty>)>,
    /// Some supertype is not declared in the snapshot.
    pub open: bool,
    /// Some supertype is not known at all, so it can be a type of the project.
    pub vague: bool,
}

pub(super) struct File<'a> {
    pub path: &'a str,
    pub language: &'a str,
    /// Comes from the tables of the JDK or a standard library.
    pub library: bool,
    /// Comes from a jar, of which only a part is here.
    pub jar: bool,
    pub facts: Cow<'a, Facts>,
    pub nodes: HashMap<((u64, u64), &'a str), &'a Value>,
}

/// What the project declares. Nothing changes it after `new`, so threads share it.
#[derive(Default)]
pub(crate) struct Tables<'a> {
    pub(super) files: Vec<File<'a>>,
    pub(super) numbers: HashMap<&'a str, usize>,
    /// Types by package and name.
    packages: HashMap<String, HashMap<String, Vec<Id>>>,
    /// Functions and properties outside of classes, by package and name.
    pub(super) top: HashMap<String, HashMap<String, Vec<Id>>>,
    /// Every package and what contains it.
    prefixes: HashSet<String>,
    /// Headers of type aliases.
    pub(super) aliases: HashSet<Id>,
    /// Type that declares a member.
    pub(super) owners: HashMap<Id, Id>,
    /// Tells apart what the jars of libraries give. Code in any file can ask for more.
    pub(crate) outside: u64,
}

/// The tables with what one thread found out so far.
#[derive(Default)]
pub(crate) struct Index<'a> {
    tables: Arc<Tables<'a>>,
    pub(super) types: RefCell<HashMap<Id, Ty>>,
    pub(super) dens: RefCell<HashMap<Id, Den>>,
    pub(super) choices: RefCell<HashMap<Id, Rc<Vec<Found>>>>,
    /// Evaluations in progress with their depth.
    active: RefCell<HashMap<(u8, Id), usize>>,
    /// Smallest depth of an evaluation that a result left out.
    low: Cell<usize>,
    retries: RefCell<HashMap<(u8, Id), u8>>,
    lineages: RefCell<HashMap<Id, Option<Rc<Lineage>>>>,
    names: RefCell<HashMap<(Id, String), Ty>>,
    settled: RefCell<HashMap<Id, Rc<Binding>>>,
    finding: RefCell<HashMap<(Id, String), usize>>,
    /// What the paths of imports in Scala mean.
    targets: RefCell<HashMap<(Id, String), Den>>,
    /// Scope and number of the import that is looked up. It only sees those before.
    limit: Cell<Option<(Id, usize)>>,
    pub(super) nesting: Cell<usize>,
}

impl<'a> std::ops::Deref for Index<'a> {
    type Target = Tables<'a>;
    fn deref(&self) -> &Tables<'a> {
        &self.tables
    }
}

impl<'a> Index<'a> {
    pub(crate) fn over(tables: Arc<Tables<'a>>) -> Self {
        Self {
            tables,
            ..Self::default()
        }
    }

    pub(crate) fn tables(&self) -> &Arc<Tables<'a>> {
        &self.tables
    }

    /// Only while `new` builds them.
    pub(super) fn own(&mut self) -> &mut Tables<'a> {
        Arc::get_mut(&mut self.tables).expect("tables are not shared yet")
    }
}

/// Packages that every file imports.
pub(super) fn implicit(language: &str) -> &'static [&'static str] {
    match language {
        "kotlin" => &[
            "kotlin",
            "kotlin.annotation",
            "kotlin.collections",
            "kotlin.comparisons",
            "kotlin.io",
            "kotlin.ranges",
            "kotlin.sequences",
            "kotlin.text",
            "kotlin.jvm",
            "java.lang",
        ],
        "scala" => &["scala.Predef", "scala", "java.lang"],
        _ => &["java.lang"],
    }
}

/// Kotlin and Scala names of JDK types.
fn canonical(name: &str) -> &str {
    let short = match name.strip_prefix("kotlin.").or(name.strip_prefix("scala.")) {
        Some(short) => short,
        None => return name,
    };
    match short {
        "Any" | "AnyRef" => "java.lang.Object",
        "String" => "java.lang.String",
        "CharSequence" => "java.lang.CharSequence",
        "Number" => "java.lang.Number",
        "Comparable" => "java.lang.Comparable",
        "Throwable" => "java.lang.Throwable",
        "Enum" => "java.lang.Enum",
        "Annotation" => "java.lang.annotation.Annotation",
        "Int" => "java.lang.Integer",
        "Long" => "java.lang.Long",
        "Short" => "java.lang.Short",
        "Byte" => "java.lang.Byte",
        "Char" => "java.lang.Character",
        "Float" => "java.lang.Float",
        "Double" => "java.lang.Double",
        "Boolean" => "java.lang.Boolean",
        "collections.Iterable" | "collections.MutableIterable" if name.starts_with('k') => {
            "java.lang.Iterable"
        }
        "collections.Iterator" | "collections.MutableIterator" if name.starts_with('k') => {
            "java.util.Iterator"
        }
        "collections.Collection" | "collections.MutableCollection" if name.starts_with('k') => {
            "java.util.Collection"
        }
        "collections.List" | "collections.MutableList" if name.starts_with('k') => "java.util.List",
        "collections.Set" | "collections.MutableSet" if name.starts_with('k') => "java.util.Set",
        "collections.Map" | "collections.MutableMap" if name.starts_with('k') => "java.util.Map",
        "collections.Map.Entry" | "collections.MutableMap.MutableEntry"
            if name.starts_with('k') =>
        {
            "java.util.Map.Entry"
        }
        _ => name,
    }
}

fn shared(a: &str, b: &str) -> usize {
    let (a, b) = (a.split('/'), b.split('/'));
    a.zip(b).take_while(|(a, b)| a == b).count()
}

impl<'a> Index<'a> {
    pub(super) fn add(&mut self, mut file: File<'a>) {
        let number = self.files.len();
        // The class that Java sees for a Kotlin file takes its name from the path.
        if let Some(at) = file.facts.types.iter().position(|t| t.kind == "facade") {
            let facts = file.facts.to_mut();
            if facts.types[at].name.is_empty() {
                let name = file.path.rsplit('/').next().unwrap_or_default();
                let name = name.split('.').next().unwrap_or_default();
                let (first, rest) = name.split_at(name.chars().next().map_or(0, char::len_utf8));
                facts.types[at].name = format!("{}{rest}Kt", first.to_uppercase());
            }
            facts.scopes[0].types.push(at);
        }
        for (at, scope) in file.facts.scopes.iter().enumerate() {
            if let Some(package) = self.package_of(&file.facts, at) {
                for &ty in &scope.types {
                    let known = self.own().packages.entry(package.clone()).or_default();
                    let name = file.facts.types[ty].name.clone();
                    known.entry(name).or_default().push((number, ty));
                }
                for &member in &scope.members {
                    let known = self.own().top.entry(package.clone()).or_default();
                    let name = file.facts.members[member].name.clone();
                    known.entry(name).or_default().push((number, member));
                }
            }
        }
        for (at, ty) in file.facts.types.iter().enumerate() {
            if ty.kind == "alias" {
                self.own().aliases.insert((number, ty.scope));
            }
            for &member in &ty.members {
                self.own().owners.insert((number, member), (number, at));
            }
        }
        self.own().numbers.insert(file.path, number);
        self.own().files.push(file);
    }

    /// Whether the project declares a type outside of others with this name.
    pub(super) fn is_own(&self, package: &str, name: &str) -> bool {
        let known = self.packages.get(package).and_then(|p| p.get(name));
        known.is_some_and(|all| all.iter().any(|id| !self.files[id.0].library))
    }

    /// Whether a package has a type or a function of this name.
    pub(super) fn knows(&self, package: &str, name: &str, sort: Sort) -> bool {
        let all = match sort {
            Sort::Type => &self.packages,
            Sort::Function => &self.top,
        };
        all.get(package).is_some_and(|p| p.contains_key(name))
    }

    /// Package whose direct members a scope holds.
    fn package_of(&self, facts: &Facts, at: usize) -> Option<String> {
        let scope = &facts.scopes[at];
        if at == 0 {
            return Some(scope.package.clone().unwrap_or_default());
        }
        // Scala nests packages. Each states its full name.
        scope.package.clone()
    }

    pub(super) fn row(&self, id: Id) -> &Row {
        &self.files[id.0].facts.rows[id.1]
    }

    pub(super) fn scope(&self, id: Id) -> &Scope {
        &self.files[id.0].facts.scopes[id.1]
    }

    pub(super) fn class(&self, id: Id) -> &Type {
        &self.files[id.0].facts.types[id.1]
    }

    pub(super) fn member(&self, id: Id) -> &Member {
        &self.files[id.0].facts.members[id.1]
    }

    pub(super) fn language(&self, file: usize) -> &'a str {
        self.files[file].language
    }

    /// Class whose body or header contains a scope.
    pub(super) fn around(&self, (file, mut scope): Id) -> Option<Id> {
        loop {
            let entry = self.scope((file, scope));
            if entry.owner != 0 {
                return Some((file, entry.owner - 1));
            }
            if scope == 0 {
                return None;
            }
            scope = entry.parent;
        }
    }

    /// Class that directly contains a class.
    pub(super) fn outer(&self, ty: Id) -> Option<Id> {
        let header = self.class(ty).scope;
        self.around((ty.0, self.scope((ty.0, header)).parent))
    }

    pub(super) fn outermost(&self, mut ty: Id) -> Id {
        while let Some(outer) = self.outer(ty) {
            ty = outer;
        }
        ty
    }

    pub(super) fn full_name(&self, ty: Id) -> String {
        let name = &self.class(ty).name;
        if let Some(outer) = self.outer(ty) {
            return format!("{}.{name}", self.full_name(outer));
        }
        let mut scope = self.scope((ty.0, self.class(ty).scope)).parent;
        loop {
            let entry = self.scope((ty.0, scope));
            match &entry.package {
                Some(package) if !package.is_empty() => return format!("{package}.{name}"),
                _ if scope == 0 => return name.clone(),
                _ => scope = entry.parent,
            }
        }
    }

    /// Whether two types have one name, also across the JVM languages.
    pub(super) fn same(&self, a: Id, b: Id) -> bool {
        // Names that differ between Java and the other two.
        let java = |name: &'_ str| {
            matches!(name, "Object" | "Integer" | "Character" | "Entry")
                || name.starts_with("Any")
                || name.starts_with("Mutable")
        };
        a == b || {
            let (name, other) = (&self.class(a).name, &self.class(b).name);
            (name == other || java(name) || java(other))
                && canonical(&self.full_name(a)) == canonical(&self.full_name(b))
        }
    }

    /// Whether a type is the one of this name in the JDK.
    pub(super) fn is(&self, ty: &Ty, name: &str) -> bool {
        matches!(ty, Ty::Own(id, _) if canonical(&self.full_name(*id)) == name)
    }

    /// The declaration that a file means if several share a full name. Build
    /// modules and platforms repeat names, and the closest one is visible.
    pub(super) fn closest(&self, file: usize, all: &[Id]) -> Option<Id> {
        let own = |id: &&Id| !self.files[id.0].library;
        let mut left: Vec<_> = all.iter().filter(own).copied().collect();
        if left.is_empty() {
            left = all.to_vec();
        }
        if left.len() > 1 {
            let near = |id: &Id| {
                if id.0 == file {
                    usize::MAX
                } else {
                    shared(self.files[file].path, self.files[id.0].path)
                }
            };
            let best = left.iter().map(near).max()?;
            left.retain(|id| near(id) == best);
        }
        match left[..] {
            [only] => Some(only),
            _ => None,
        }
    }

    // Names of types

    /// Own type with its type parameters as arguments.
    pub(super) fn itself(&self, ty: Id) -> Ty {
        let scope = (ty.0, self.class(ty).scope);
        let generics = self.scope(scope).generics.iter();
        Ty::Own(
            ty,
            generics
                .map(|(name, _)| Ty::Param(scope, name.clone()))
                .collect(),
        )
    }

    /// Types of a package. An object of Scala stands for a class that is missing.
    fn packaged(&self, package: &str, name: &str) -> Option<&Vec<Id>> {
        let known = self.packages.get(package)?;
        known.get(name).or_else(|| known.get(&format!("{name}$")))
    }

    /// Type alias of this full name.
    pub(super) fn alias(&self, file: usize, path: &str) -> Option<Id> {
        let (package, name) = path.rsplit_once('.').unwrap_or(("", path));
        let known = self.packages.get(package).and_then(|p| p.get(name));
        let ty = match known {
            Some(all) => self.closest(file, all)?,
            None if self.language(file) == "scala" && !package.is_empty() => {
                match self.path(file, &self.objective(file, package)) {
                    Den::Type(Ty::Own(id, _)) => self.nested_type(id, name)?,
                    _ => return None,
                }
            }
            None => return None,
        };
        (self.class(ty).kind == "alias").then_some(ty)
    }

    /// An alias stands for its type.
    pub(super) fn denoted(&self, ty: Id) -> Ty {
        let class = self.class(ty);
        match class.supers[..] {
            [row] if class.kind == "alias" => self.ty((ty.0, row)),
            _ => Ty::Own(ty, vec![]),
        }
    }

    /// The same for the class of a value.
    pub(super) fn held(&self, ty: &Ty, name: &str) -> Option<Id> {
        match ty {
            Ty::Own(id, _) => self.nested_type(*id, name),
            Ty::All(all) => all.iter().find_map(|t| self.held(t, name)),
            Ty::Param(..) | Ty::Open(..) => self.bounds(ty).iter().find_map(|t| self.held(t, name)),
            _ => None,
        }
    }

    /// Type of this name that a class declares or inherits.
    pub(super) fn inner(&self, owner: Id, name: &str) -> Option<Ty> {
        self.nested_type(owner, name).map(|id| self.denoted(id))
    }

    /// The same, but an alias is given itself.
    pub(super) fn nested_type(&self, owner: Id, name: &str) -> Option<Id> {
        let direct = |id: Id| {
            let class = self.class(id);
            let types = class.types.iter().map(|&t| (id.0, t));
            types.rev().find(|&t| self.class(t).name == name)
        };
        if let Some(found) = direct(owner) {
            return Some(found);
        }
        let companions = self.class(owner).types.iter();
        for companion in companions.map(|&t| (owner.0, t)) {
            if self.class(companion).is("companion") {
                if let Some(found) = direct(companion) {
                    return Some(found);
                }
            }
        }
        let lineage = self.lineage(owner)?;
        lineage.types.iter().skip(1).find_map(|(id, _)| direct(*id))
    }

    /// Type below another one in a path. Only an object holds types in Scala.
    fn step(&self, owner: Id, name: &str, last: bool) -> Option<Ty> {
        let object = format!("{name}$");
        let (first, second) = if last {
            (name, object.as_str())
        } else {
            (object.as_str(), name)
        };
        self.inner(owner, first)
            .or_else(|| self.inner(owner, second))
    }

    /// What a full name denotes. The longest known package wins.
    pub(super) fn path(&self, file: usize, path: &str) -> Den {
        let parts: Vec<_> = path.split('.').collect();
        for at in (0..parts.len()).rev() {
            let package = parts[..at].join(".");
            let object = format!("{}$", parts[at]);
            let types = match at + 1 == parts.len() {
                true => self.packaged(&package, parts[at]),
                false => self
                    .packaged(&package, &object)
                    .or(self.packaged(&package, parts[at])),
            };
            let Some(types) = types else {
                continue;
            };
            let Some(mut ty) = self.closest(file, types) else {
                return Den::Nothing;
            };
            for (depth, name) in parts[at + 1..].iter().enumerate() {
                match self.step(ty, name, at + 2 + depth == parts.len()) {
                    Some(Ty::Own(id, _)) => ty = id,
                    _ => {
                        let last = at + 1 + depth == parts.len() - 1;
                        let found = last.then(|| self.constant(ty, name)).flatten();
                        return found.map_or(Den::Nothing, Den::Value);
                    }
                }
            }
            return Den::Type(self.denoted(ty));
        }
        if self.prefixes.contains(path) {
            return Den::Package(path.to_owned());
        }
        Den::Nothing
    }

    fn constant(&self, ty: Id, name: &str) -> Option<Ty> {
        let (fields, _) = self.fields(&self.itself(ty), name);
        fields.first().map(|f| self.result(f))
    }

    /// Type that a simple name denotes in a scope.
    pub(super) fn named(&self, at: Id, name: &str) -> Ty {
        let found = self.meant(at, name);
        match found {
            Ty::Own(id, _) if self.class(id).kind == "alias" => self.denoted(id),
            _ => found,
        }
    }

    /// The same, but an alias is given itself.
    pub(super) fn meant(&self, at: Id, name: &str) -> Ty {
        let key = match self.limit.get().filter(|(scope, _)| *scope == at) {
            Some((_, number)) => (at, format!("{name}\n{number}")),
            None => (at, name.to_owned()),
        };
        if let Some(known) = self.names.borrow().get(&key) {
            return known.clone();
        }
        // The supertypes of a class can name its own members.
        let Some((found, whole)) = self.guarded(&key, || self.find(at, name)) else {
            return Ty::Unknown;
        };
        if whole {
            self.names.borrow_mut().insert(key, found.clone());
        }
        found
    }

    fn find(&self, (file, mut scope): Id, name: &str) -> Ty {
        let language = self.language(file);
        // A Scala import of a class is also one of its object.
        let (plain, object) = match name.strip_suffix('$') {
            Some(plain) if language == "scala" => (plain, "$"),
            _ => (name, ""),
        };
        let own_type = |id: Id| Ty::Own(id, vec![]);
        loop {
            let entry = self.scope((file, scope));
            if entry.generics.iter().any(|(own, _)| own == name) {
                return Ty::Param((file, scope), name.to_owned());
            }
            if entry.owner != 0 {
                if let Some(found) = self.nested_type((file, entry.owner - 1), name) {
                    return own_type(found);
                }
                // Types that a self type adds.
                if entry.receiver != 0 && language == "scala" {
                    if let Ty::All(all) = self.ty((file, entry.receiver)) {
                        let ids = all.iter().filter_map(|t| match t {
                            Ty::Own(id, _) => Some(*id),
                            _ => None,
                        });
                        let found = ids.skip(1).find_map(|id| self.nested_type(id, name));
                        if let Some(found) = found {
                            return own_type(found);
                        }
                    }
                }
            }
            let own = entry.types.iter().map(|&t| (file, t)).rev();
            let own = own.clone().find(|&t| self.class(t).name == name);
            // Imports hide the package in Kotlin, but not in Java and Scala.
            if let (Some(own), false) = (own, language == "kotlin") {
                return own_type(own);
            }
            let imports = self.imports_of((file, scope));
            let numbered = imports.iter().enumerate();
            for (number, import) in numbered.clone().filter(|(_, i)| i.name == plain) {
                let path = format!("{}{object}", import.path);
                if let Some(found) = self.alias(file, &path) {
                    return own_type(found);
                }
                match self.target((file, scope), number, &path) {
                    Den::Type(ty) => return ty,
                    Den::Nothing if !import.fixed => return Ty::External(path),
                    _ => {}
                }
            }
            if let Some(own) = own {
                return own_type(own);
            }
            if let Some(package) = self.package_of(&self.files[file].facts, scope) {
                if let Some(all) = self.packaged(&package, name) {
                    let found = self.closest(file, all);
                    return found.map_or(Ty::Unknown, own_type);
                }
            }
            let mut found = Vec::new();
            for (number, import) in numbered.filter(|(_, i)| i.opens(name)) {
                if let Some(ty) = self.below((file, scope), number, &import.path, name) {
                    if !found.contains(&ty) {
                        found.push(ty);
                    }
                }
            }
            match found.len() {
                0 => {}
                1 => return found.remove(0),
                _ => return Ty::Unknown,
            }
            if scope == 0 {
                break;
            }
            scope = entry.parent;
        }
        let found = implicit(language).iter();
        let found = found.filter_map(|package| self.below((file, 0), 0, package, name));
        found
            .into_iter()
            .next()
            .unwrap_or_else(|| Ty::External(name.to_owned()))
    }

    /// Type that a wildcard import of `path` makes visible.
    fn below(&self, scope: Id, number: usize, path: &str, name: &str) -> Option<Ty> {
        if let Some(all) = self.packages.get(path).and_then(|p| p.get(name)) {
            return self.closest(scope.0, all).map(|id| Ty::Own(id, vec![]));
        }
        let found = match self.target(scope, number, &self.objective(scope.0, path)) {
            Den::Type(Ty::Own(id, _)) | Den::Value(Ty::Own(id, _)) => self.nested_type(id, name),
            _ => None,
        };
        found.map(|id| Ty::Own(id, vec![]))
    }

    /// Path of the object that a wildcard import in Scala means.
    pub(super) fn objective(&self, file: usize, path: &str) -> String {
        let object = format!("{path}$");
        let scala = self.language(file) == "scala";
        if scala && matches!(self.path(file, &object), Den::Type(_)) {
            object
        } else {
            path.to_owned()
        }
    }

    /// What the path of an import means. In Scala it can start with any visible name.
    pub(super) fn reach(&self, scope: Id, path: &str) -> Den {
        match self.path(scope.0, path) {
            Den::Nothing if self.language(scope.0) == "scala" => {}
            found => return found,
        }
        let key = (scope, format!("import {path}"));
        let found = self.guarded(&key, || self.follow(scope, path));
        found.map_or(Den::Nothing, |(found, _)| found)
    }

    fn follow(&self, scope: Id, path: &str) -> Den {
        let mut names = path.split('.');
        let mut found = self.lookup(scope, None, names.next().unwrap_or_default());
        for name in names {
            found = self.select(found, scope, name);
        }
        match found {
            Den::Type(Ty::External(_)) => Den::Nothing,
            found => found,
        }
    }

    /// The same for the import with this number in its scope.
    pub(super) fn target(&self, scope: Id, number: usize, path: &str) -> Den {
        match self.path(scope.0, path) {
            Den::Nothing if self.language(scope.0) == "scala" => {}
            found => return found,
        }
        let key = (scope, format!("{number} {path}"));
        if let Some(known) = self.targets.borrow().get(&key) {
            return known.clone();
        }
        let outer = self.limit.replace(Some((scope, number)));
        let found = self.guarded(&key, || self.follow(scope, path));
        self.limit.set(outer);
        let Some((found, whole)) = found else {
            return Den::Nothing;
        };
        if whole {
            self.targets.borrow_mut().insert(key, found.clone());
        }
        found
    }

    /// Full path of one that starts in an enclosing package.
    pub(super) fn relative(&self, scope: Id, path: &str) -> Option<String> {
        let mut parts = path.split('.');
        let first = parts.next().unwrap_or_default();
        let second = parts.next().filter(|n| *n != "_");
        // A value of a class around it is closer.
        let mut class = self.around(scope);
        while let Some(ty) = class {
            let mut members = self
                .class(ty)
                .members
                .iter()
                .map(|&m| self.member((ty.0, m)));
            if members.any(|m| m.name == first && m.kind != "new") {
                return None;
            }
            class = self.outer(ty);
        }
        let mut packages = self.enclosing(scope).into_iter().filter(|p| !p.is_empty());
        // An inherited value can have the name of a package, so look a step further.
        let holds = |package: &str| {
            second.is_none_or(|name| {
                self.prefixes.contains(&format!("{package}.{name}"))
                    || self.packaged(package, name).is_some()
                    || self.top.get(package).is_some_and(|t| t.contains_key(name))
            })
        };
        let package = packages.find(|package| {
            let path = format!("{package}.{first}");
            self.prefixes.contains(&path) && holds(&path) || self.packaged(package, first).is_some()
        });
        let package = package.or_else(|| {
            // `scala` itself is always visible.
            let known = self.prefixes.contains(&format!("scala.{first}"));
            known.then(|| "scala".to_owned())
        });
        package.map(|package| format!("{package}.{path}"))
    }

    /// Make the paths of Scala imports absolute that start in an enclosing package.
    pub(super) fn settle(&mut self) {
        let tables = self.own();
        for package in tables.packages.keys().chain(tables.top.keys()) {
            let ends = package.match_indices('.').map(|(at, _)| at);
            tables
                .prefixes
                .extend(ends.map(|at| package[..at].to_owned()));
            tables.prefixes.insert(package.clone());
        }
        for file in 0..self.files.len() {
            if self.files[file].language != "scala" || self.files[file].library {
                continue;
            }
            let mut changes = Vec::new();
            for (at, scope) in self.files[file].facts.scopes.iter().enumerate() {
                for (number, import) in scope.imports.iter().enumerate() {
                    if let Some(path) = self.relative((file, at), &import.path) {
                        changes.push((at, number, path));
                    }
                }
            }
            let facts = self.own().files[file].facts.to_mut();
            for (at, number, path) in changes {
                facts.scopes[at].imports[number].path = path;
            }
        }
    }

    /// Packages around a scope, the innermost first.
    pub(super) fn enclosing(&self, (file, mut at): Id) -> Vec<String> {
        let mut seen = Vec::new();
        loop {
            let entry = self.scope((file, at));
            seen.extend(entry.package.clone());
            if at == 0 {
                break;
            }
            at = entry.parent;
        }
        if seen.is_empty() {
            seen.push(String::new());
        }
        seen
    }

    // Supertypes

    pub(super) fn binding(&self, ty: Id, arguments: &[Ty]) -> Binding {
        let scope = (ty.0, self.class(ty).scope);
        let generics = self.scope(scope).generics.iter();
        let pairs = generics.zip(arguments);
        pairs
            .map(|((name, _), a)| (Ty::Param(scope, name.clone()), a.clone()))
            .collect()
    }

    pub(super) fn lineage(&self, ty: Id) -> Option<Rc<Lineage>> {
        self.once(&self.lineages, (3, ty), None, || self.ancestry(ty))
    }

    fn ancestry(&self, ty: Id) -> Option<Rc<Lineage>> {
        let Ty::Own(_, own) = self.itself(ty) else {
            return None;
        };
        let mut result = Lineage {
            types: vec![(ty, own)],
            open: false,
            vague: false,
        };
        let supers = self.class(ty).supers.iter();
        let mut supers: Vec<_> = supers.map(|&row| self.ty((ty.0, row))).collect();
        let scala = self.language(ty.0) == "scala";
        if scala {
            supers = supers.into_iter().map(|t| self.nominal(t)).collect();
            result.open = self.class(ty).kind == "open";
            result.vague = result.open;
        }
        let interface = |ty: &Ty| match ty {
            Ty::Own(id, _) => matches!(self.class(*id).kind.as_str(), "interface" | "trait"),
            _ => false,
        };
        // A method of the superclass hides those of interfaces.
        if !scala {
            supers.sort_by_key(interface);
        }
        let roots: &[&str] = match self.language(ty.0) {
            "kotlin" => &["kotlin.Any"],
            "scala" => &["java.lang.Object"],
            _ => &["java.lang.Object"],
        };
        // A class without a superclass inherits from the root before its interfaces.
        let bare = !interface(&Ty::Own(ty, vec![])) && supers.iter().all(interface);
        for root in roots {
            if let Den::Type(root) = self.path(ty.0, root) {
                supers.insert(if bare { 0 } else { supers.len() }, root);
            }
        }
        for base in supers {
            let Ty::Own(id, arguments) = &base else {
                // The tables leave out types that programs hardly name.
                let file = &self.files[ty.0];
                result.open |= !file.library || file.jar;
                result.vague |= base == Ty::Unknown;
                continue;
            };
            let Some(above) = self.lineage(*id) else {
                continue;
            };
            result.open |= above.open;
            result.vague |= above.vague;
            let binding = self.binding(*id, arguments);
            let mut place = 1;
            for (id, arguments) in &above.types {
                if !result.types.iter().any(|(known, _)| known == id) {
                    let arguments = arguments.iter().map(|a| replace(a, &binding)).collect();
                    // The last trait of Scala comes first.
                    let end = result.types.len();
                    let at = if scala { place } else { end };
                    result.types.insert(at.min(end), (*id, arguments));
                    place += 1;
                }
            }
        }
        Some(Rc::new(result))
    }

    /// A function type of Scala as the trait that it stands for, and tuples and arrays
    /// as classes with their methods.
    pub(super) fn nominal(&self, ty: Ty) -> Ty {
        match ty {
            Ty::Function(receiver, parameters, result) => {
                let mut all: Vec<_> = receiver.into_iter().map(|r| *r).chain(parameters).collect();
                let name = format!("scala.Function{}", all.len());
                all.push(*result);
                self.library(&name, all)
            }
            Ty::Array(element) => {
                let element = self.boxed(*element);
                self.library("scala.collection.ArrayOps", vec![element])
            }
            _ => ty,
        }
    }

    /// A type as the given supertype of itself: its type arguments.
    pub(super) fn above(&self, ty: &Ty, base: Id) -> Option<Vec<Ty>> {
        match ty {
            Ty::Own(id, arguments) => {
                let lineage = self.lineage(*id)?;
                let (_, found) = lineage.types.iter().find(|(t, _)| self.same(*t, base))?;
                let binding = self.binding(*id, arguments);
                Some(found.iter().map(|a| replace(a, &binding)).collect())
            }
            Ty::All(all) => all.iter().find_map(|t| self.above(t, base)),
            Ty::Param(..) | Ty::Open(..) => {
                self.bounds(ty).iter().find_map(|t| self.above(t, base))
            }
            _ => None,
        }
    }

    /// Upper bounds of a type parameter.
    pub(super) fn bounds(&self, ty: &Ty) -> Vec<Ty> {
        let (Ty::Param(scope, name) | Ty::Open(scope, name)) = ty else {
            return vec![];
        };
        let generics = &self.scope(*scope).generics;
        let own = generics.iter().find(|(own, _)| own == name);
        let bounds: Vec<_> = own
            .into_iter()
            .flat_map(|(_, b)| b)
            .map(|&row| self.ty((scope.0, row)))
            .filter(|bound| bound != ty)
            .collect();
        if bounds.is_empty() {
            if let Den::Type(root) = self.path(scope.0, "java.lang.Object") {
                return vec![root];
            }
        }
        bounds
    }

    // Members

    /// Members of this name and kind, the closest first, and whether an unknown
    /// supertype could hold more.
    pub(super) fn members(&self, ty: &Ty, name: &str, kind: &str) -> (Vec<Found>, bool) {
        let nesting = self.nesting.get();
        if nesting > MAX_NESTING {
            return (vec![], true);
        }
        match ty {
            Ty::Own(id, arguments) => {
                let Some(lineage) = self.lineage(*id) else {
                    return (vec![], true);
                };
                let outer = self.binding(*id, arguments);
                let mut found = Vec::new();
                for (at, (owner, arguments)) in lineage.types.iter().enumerate() {
                    for &number in &self.class(*owner).members {
                        let member = (owner.0, number);
                        let entry = self.member(member);
                        if entry.name != name
                            || entry.kind != kind
                            || at > 0 && (entry.is("private") || kind == "new")
                        {
                            continue;
                        }
                        let arguments: Vec<_> =
                            arguments.iter().map(|a| replace(a, &outer)).collect();
                        let mut binding = self.binding(*owner, &arguments);
                        if self.language(owner.0) == "scala" {
                            binding.extend(self.concrete(*id).iter().cloned());
                        }
                        found.push(Found {
                            member,
                            owner: Some(*owner),
                            binding,
                        });
                    }
                }
                (found, lineage.open)
            }
            Ty::Param(..) | Ty::Open(..) => {
                self.nesting.set(nesting + 1);
                let result = self.members(&Ty::All(self.bounds(ty)), name, kind);
                self.nesting.set(nesting);
                result
            }
            Ty::All(all) => {
                let (mut found, mut open) = (Vec::<Found>::new(), false);
                for ty in all {
                    let (more, unsure) = self.members(ty, name, kind);
                    open |= unsure;
                    for item in more {
                        if !found.iter().any(|f| f.member == item.member) {
                            found.push(item);
                        }
                    }
                }
                (found, open)
            }
            Ty::Array(_) => match self.path(0, "java.lang.Object") {
                Den::Type(root) => (self.members(&root, name, kind).0, false),
                _ => (vec![], true),
            },
            _ => (vec![], true),
        }
    }

    /// Values that a Scala type gives to the abstract types of its supertypes.
    fn concrete(&self, ty: Id) -> Rc<Binding> {
        if let Some(known) = self.settled.borrow().get(&ty) {
            return known.clone();
        }
        self.settled.borrow_mut().insert(ty, Rc::default());
        let mut binding = Binding::new();
        for (base, _) in self.lineage(ty).iter().flat_map(|l| &l.types) {
            let types = self.class(*base).types.iter().map(|&t| (base.0, t));
            for open in types.filter(|&t| self.class(t).kind == "open") {
                let name = &self.class(open).name;
                if let Some(own) = self.nested_type(ty, name).filter(|&own| own != open) {
                    binding.push((Ty::Own(open, vec![]), self.denoted(own)));
                }
            }
        }
        let binding = Rc::new(binding);
        self.settled.borrow_mut().insert(ty, binding.clone());
        binding
    }

    pub(super) fn fields(&self, ty: &Ty, name: &str) -> (Vec<Found>, bool) {
        self.members(ty, name, "field")
    }

    /// Type of a member as seen through its owner.
    pub(super) fn result(&self, found: &Found) -> Ty {
        let member = self.member(found.member);
        replace(&self.ty((found.member.0, member.result)), &found.binding)
    }

    /// Objects whose members a class shows without a qualifier.
    pub(super) fn companion(&self, ty: Id) -> Option<Id> {
        let inner = self.class(ty).types.iter().map(|&t| (ty.0, t));
        if let Some(found) = inner.clone().find(|&t| self.class(t).is("companion")) {
            return Some(found);
        }
        self.counterpart(ty)
    }

    /// Class that a Scala object goes with.
    pub(super) fn described(&self, object: Id) -> Option<Id> {
        let class = self.class(object);
        if self.language(object.0) != "scala" || class.kind != "object" {
            return None;
        }
        let name = class.name.strip_suffix('$')?;
        let around = self.scope((object.0, class.scope)).parent;
        let entry = self.scope((object.0, around));
        let list = match entry.owner {
            0 => &entry.types,
            owner => &self.class((object.0, owner - 1)).types,
        };
        let found = list
            .iter()
            .find(|&&t| self.class((object.0, t)).name == name);
        found.map(|&t| (object.0, t))
    }

    /// Object of a Scala class.
    pub(super) fn counterpart(&self, ty: Id) -> Option<Id> {
        let class = self.class(ty);
        if self.language(ty.0) != "scala" || class.kind == "object" {
            return None;
        }
        let name = format!("{}$", class.name);
        let around = self.scope((ty.0, self.class(ty).scope)).parent;
        let entry = self.scope((ty.0, around));
        let list = match entry.owner {
            0 => &entry.types,
            owner => &self.class((ty.0, owner - 1)).types,
        };
        let found = list.iter().find(|&&t| self.class((ty.0, t)).name == name);
        found.map(|&t| (ty.0, t))
    }

    /// Imports of a scope that can be seen.
    fn imports_of(&self, at: Id) -> &[Import] {
        let all = &self.scope(at).imports;
        match self.limit.get() {
            Some((scope, number)) if scope == at => &all[..number],
            _ => all,
        }
    }

    /// Imports with their scope and number in it.
    pub(super) fn visible_imports(&self, at: Id) -> Vec<(Id, usize, &Import)> {
        let (file, mut scope) = at;
        let mut all = Vec::new();
        loop {
            let entry = self.scope((file, scope));
            let imports = self.imports_of((file, scope)).iter().enumerate();
            all.extend(imports.map(|(number, import)| ((file, scope), number, import)));
            if scope == 0 {
                return all;
            }
            scope = entry.parent;
        }
    }

    /// Look a name up, unless that already goes on. Also says whether the result is
    /// whole, so that it can be kept.
    fn guarded<T>(&self, key: &(Id, String), run: impl FnOnce() -> T) -> Option<(T, bool)> {
        if let Some(&depth) = self.finding.borrow().get(key) {
            self.low.set(self.low.get().min(depth));
            return None;
        }
        let depth = self.nesting.get();
        self.nesting.set(depth + 1);
        self.finding.borrow_mut().insert(key.clone(), depth);
        let outer = self.low.replace(usize::MAX);
        let value = run();
        self.finding.borrow_mut().remove(key);
        self.nesting.set(depth);
        let whole = self.low.get() >= depth;
        self.low.set(if whole {
            outer
        } else {
            self.low.get().min(outer)
        });
        Some((value, whole))
    }

    /// Evaluate once. A value that is needed for itself is unknown there, and
    /// what depends on that is not kept, unless it happens again and again.
    pub(super) fn once<T: Clone>(
        &self,
        known: &RefCell<HashMap<Id, T>>,
        key: (u8, Id),
        unknown: T,
        run: impl FnOnce() -> T,
    ) -> T {
        if let Some(value) = known.borrow().get(&key.1) {
            return value.clone();
        }
        if let Some(&depth) = self.active.borrow().get(&key) {
            self.low.set(self.low.get().min(depth));
            return unknown;
        }
        let depth = self.nesting.get();
        if depth > MAX_NESTING {
            return unknown;
        }
        self.nesting.set(depth + 1);
        self.active.borrow_mut().insert(key, depth);
        let outer = self.low.replace(usize::MAX);
        let limit = self.limit.take();
        let value = run();
        self.limit.set(limit);
        self.active.borrow_mut().remove(&key);
        self.nesting.set(depth);
        let low = self.low.get();
        let partial = low < depth;
        self.low.set(if partial { low.min(outer) } else { outer });
        let keep = !partial || {
            let mut retries = self.retries.borrow_mut();
            let count = retries.entry(key).or_default();
            *count += 1;
            *count > 3
        };
        if keep {
            known.borrow_mut().insert(key.1, value.clone());
        }
        value
    }
}

/// Put values in the place of type parameters.
pub(super) fn replace(ty: &Ty, binding: &Binding) -> Ty {
    if binding.is_empty() {
        return ty.clone();
    }
    let all = |list: &[Ty]| list.iter().map(|t| replace(t, binding)).collect();
    match ty {
        Ty::Param(..) | Ty::Open(..) => match binding.iter().find(|(p, _)| p == ty) {
            Some((_, value)) => value.clone(),
            None => ty.clone(),
        },
        Ty::Own(_, arguments) if arguments.is_empty() => {
            let found = binding.iter().find(|(p, _)| p == ty);
            found.map_or_else(|| ty.clone(), |f| f.1.clone())
        }
        Ty::Own(id, arguments) => Ty::Own(*id, all(arguments)),
        Ty::Array(element) => Ty::Array(Box::new(replace(element, binding))),
        Ty::Function(receiver, parameters, result) => Ty::Function(
            receiver.as_ref().map(|r| Box::new(replace(r, binding))),
            all(parameters),
            Box::new(replace(result, binding)),
        ),
        Ty::All(list) => Ty::All(all(list)),
        _ => ty.clone(),
    }
}
