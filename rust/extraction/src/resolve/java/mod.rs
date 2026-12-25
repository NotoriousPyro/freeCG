// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! References in Java, Kotlin and Scala, resolved as a compiler does.
//!
//! `annotate` stores the scopes, types, members and expressions of a file next to
//! its nodes (`facts`), read from the syntax tree by one reader per language. The
//! `Index` joins the files of a snapshot with tables of the JDK and the standard
//! libraries. These give types to expressions like `list.stream().map(..)`, so that
//! a call of a project method after them is found. They never are a target.
//!
//! `index` finds types, supertypes and members, `calls` infers types and picks
//! overloads. What stays ambiguous, or depends on a type that is not declared in
//! the snapshot, is unresolved.

mod calls;
pub(super) mod face;
pub(super) mod facts;
mod index;
mod reader;
#[cfg(test)]
pub(crate) mod tests;

use super::{nodes, Files, Hit, Names};
use crate::jars::{self, Wanted};
use crate::value::Value;
use facts::{Builder, Facts, Member, Op, Parameter};
pub(crate) use index::Index;
use index::{Den, File, Found, Ty};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::OnceLock;

/// Signatures of public JDK types, one section for each package. Written by
/// baseline/jvm-audit/Jdk.java.
const JDK: &str = include_str!("jdk.txt");

pub(crate) fn annotate(file: &mut Value, language: &str, source: &str) {
    if let Some(builder) = reading(language, source) {
        builder.finish(file);
    }
}

fn reading<'s>(language: &str, source: &'s str) -> Option<Builder<'s>> {
    let read = match language {
        "java" => reader::read,
        "kotlin" => super::kotlin::read,
        "scala" => super::scala::read,
        _ => return None,
    };
    facts::read(language, source, read)
}

fn library() -> &'static [(&'static str, Facts)] {
    static LIBRARY: OnceLock<Vec<(&'static str, Facts)>> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        let sources = [
            ("java", JDK),
            ("kotlin", super::kotlin::LIBRARY),
            ("scala", super::scala::LIBRARY),
        ];
        let mut files = Vec::new();
        for (language, source) in sources {
            let packages = source
                .lines()
                .filter_map(|line| line.strip_prefix("package "));
            let packages: Vec<_> = packages.map(|name| name.trim_end_matches(';')).collect();
            for section in source.split("package ").skip(1) {
                let source = format!("package {section}");
                let Some(mut builder) = reading(language, &source) else {
                    continue;
                };
                let imports = packages.iter().map(|p| facts::Import {
                    path: (*p).to_owned(),
                    ..facts::Import::default()
                });
                if language != "scala" {
                    builder.facts.scopes[0].imports.extend(imports);
                }
                files.push((language, builder.facts));
            }
        }
        files
    })
}

impl<'a> Index<'a> {
    pub(crate) fn new(files: &'a Files) -> Self {
        let mut index = Self::default();
        let mut own = files.iter().filter(|(_, f)| !f["jvm"].is_null()).peekable();
        if own.peek().is_none() {
            return index;
        }
        for (language, facts) in library() {
            index.add(File {
                path: "",
                language,
                library: true,
                jar: false,
                facts: Cow::Borrowed(facts),
                nodes: HashMap::new(),
            });
        }
        for (path, file) in own {
            let mut known = HashMap::new();
            for node in
                nodes(file).filter(|n| !matches!(n["kind"].as_str(), Some("import" | "file")))
            {
                if let (Some(line), Some(column), Some(name)) = (
                    node["startLine"].as_u64(),
                    node["startColumn"].as_u64(),
                    node["name"].as_str(),
                ) {
                    let name = name.trim_matches('`');
                    known.entry(((line, column), name)).or_insert(node);
                }
            }
            let language = nodes(file).find(|n| n["kind"] == "file");
            let language = language.and_then(|n| n["language"].as_str());
            index.add(File {
                path,
                language: language.unwrap_or("java"),
                library: false,
                jar: false,
                facts: Cow::Owned(Facts::decode(&file["jvm"])),
                nodes: known,
            });
            index.generated(file);
        }
        index.libraries(files);
        index.settle();
        index
    }

    /// Add what the project can reach in the jars of its libraries.
    fn libraries(&mut self, files: &Files) {
        // One with a class of the project is an older build of it.
        let set = files
            .libraries()
            .without(|package, name| self.is_own(package, name));
        if set.is_empty() {
            return;
        }
        let mut wanted = Wanted::default();
        let own = self.files.iter().filter(|f| !f.library);
        for facts in own.map(|f| &f.facts) {
            for scope in &facts.scopes {
                wanted.open.extend(scope.package.as_deref());
                for import in &scope.imports {
                    let path = import.path.as_str();
                    wanted.paths.insert(path);
                    if import.name.is_empty() {
                        wanted.open.insert(path);
                    } else {
                        wanted.names.insert(&import.name);
                    }
                    wanted.names.extend(path.rsplit('.').next());
                }
            }
            for row in &facts.rows {
                if row.op == Op::Type && row.name.contains('.') {
                    wanted.paths.insert(&row.name);
                }
                wanted.names.extend(row.name.split('.'));
            }
        }
        let known = |package: &str, name: &str, sort| self.knows(package, name, sort);
        let found = jars::reach(&set, &wanted, &known);
        let mut hash = DefaultHasher::new();
        for (language, facts) in &found {
            (language, facts).hash(&mut hash);
        }
        self.own().outside = hash.finish();
        for (language, facts) in found {
            self.add(File {
                path: "",
                language,
                library: true,
                jar: true,
                facts: Cow::Owned(facts),
                nodes: HashMap::new(),
            });
        }
    }

    /// Methods that extraction derives from Lombok annotations.
    fn generated(&mut self, file: &'a Value) {
        let number = self.files.len() - 1;
        let lombok = |n: &&Value| {
            let marks = n["decorators"].as_array();
            marks.is_some_and(|m| m.iter().any(|m| m == "lombok"))
        };
        let mut owners = HashMap::new();
        for node in nodes(file).filter(lombok) {
            if owners.is_empty() {
                let types = 0..self.files[number].facts.types.len();
                owners.extend(types.map(|t| (self.full_name((number, t)), t)));
            }
            let (Some(name), Some(qualified)) =
                (node["name"].as_str(), node["qualifiedName"].as_str())
            else {
                continue;
            };
            let owner = qualified
                .rsplit_once("::")
                .map(|(o, _)| o.replace("::", "."));
            let Some(&owner) = owner.and_then(|o| owners.get(&o)) else {
                continue;
            };
            let place = (
                node["startLine"].as_u64().unwrap_or_default(),
                node["startColumn"].as_u64().unwrap_or_default(),
            );
            let facts = self.own().files[number].facts.to_mut();
            let class = &facts.types[owner];
            let fields = class.members.iter().map(|&m| &facts.members[m]);
            let field = fields
                .into_iter()
                .find(|m| m.kind == "field" && m.place == place);
            let ty = field.map_or(0, |f| f.result);
            let setter = name.starts_with("set") && field.is_some();
            let parameter = Parameter {
                ty,
                ..Parameter::default()
            };
            let member = Member {
                name: name.to_owned(),
                kind: "method".into(),
                place,
                scope: class.scope,
                parameters: Vec::from_iter(setter.then_some(parameter)),
                result: if setter { 0 } else { ty },
                marks: Vec::from_iter((node["isStatic"] == true).then(|| "static".to_owned())),
                ..Member::default()
            };
            let at = facts.members.len();
            facts.members.push(member);
            facts.types[owner].members.push(at);
            self.own().owners.insert((number, at), (number, owner));
        }
    }

    fn class_node(&self, ty: &Ty) -> Option<&'a Value> {
        let Ty::Own(id, _) = ty else {
            return None;
        };
        let class = self.class(*id);
        let nodes = &self.files[id.0].nodes;
        nodes
            .get(&(class.place, class.name.trim_end_matches('$')))
            .copied()
    }

    fn member_node(&self, found: &Found) -> Option<&'a Value> {
        let member = self.member(found.member);
        // The `apply` that the compiler makes for a case class stands for it.
        if member.is("made") {
            let types = &self.files[found.member.0].facts.types;
            let class = types.iter().position(|t| t.scope == member.scope)?;
            return self.class_node(&Ty::Own((found.member.0, class), vec![]));
        }
        if member.kind == "new" {
            return self.class_node(&Ty::Own(found.owner?, vec![]));
        }
        let nodes = &self.files[found.member.0].nodes;
        nodes.get(&(member.place, member.name.as_str())).copied()
    }

    pub(crate) fn resolve(&self, names: &Names<'a>, path: &str, site: &Value) -> Option<Hit<'a>> {
        let row = site["jvm"].as_u64()? as usize;
        let file = *self.numbers.get(path)?;
        let id = (file, row);
        let entry = self.row(id);
        let full = site["referenceName"].as_str()?;
        let hit = |node, strategy, confidence| Hit {
            node,
            strategy,
            confidence,
        };
        // Whether an import of this file names what is used here.
        let imported = |scope: usize, name: &str| {
            let imports = self.visible_imports((file, scope));
            imports.iter().any(|(_, _, i)| i.name == name)
        };
        let class = |ty: &Ty, scope: usize| {
            let node = self.class_node(ty)?;
            let name = full.split(['.', '<', '[']).next().unwrap_or(full);
            Some(if imported(scope, name) {
                Hit::imported(node)
            } else {
                exact(names, path, node)
            })
        };
        match site["referenceKind"].as_str()? {
            "imports" if self.language(file) == "scala" => {
                let rows = [row].into_iter().chain(entry.at[1..].iter().copied());
                let mut rows =
                    rows.map(|row| (file, entry.at[0], self.row((file, row)).name.as_str()));
                rows.find_map(|(file, scope, path)| self.imported((file, scope), path))
            }
            "imports" => match self.path(file, &entry.name) {
                Den::Type(_) if self.alias(file, &entry.name).is_some() => {
                    let alias = self.alias(file, &entry.name)?;
                    self.class_node(&Ty::Own(alias, vec![])).map(Hit::imported)
                }
                Den::Type(ty) if entry.at[0] == 0 => self.class_node(&ty).map(Hit::imported),
                found => {
                    let (owner, name) = entry.name.rsplit_once('.').unwrap_or(("", &entry.name));
                    // Kotlin functions and properties outside of classes.
                    if let (Den::Nothing, Some(first)) = (&found, self.global(file, owner, name)) {
                        return self.member_node(&first).map(Hit::imported);
                    }
                    let Den::Type(owner) = self.path(file, owner) else {
                        return None;
                    };
                    let mut members = self.members(&owner, name, "method").0;
                    members.extend(self.members(&owner, name, "field").0);
                    // The import names all overloads. The first one stands for them.
                    let first = members.iter().min_by_key(|f| (f.owner, f.member));
                    match (first, found) {
                        (Some(first), _) => self.member_node(first),
                        (_, Den::Type(ty)) => self.class_node(&ty),
                        _ => None,
                    }
                    .map(Hit::imported)
                }
            },
            "function_ref" => match &self.referent(id)[..] {
                [only] => Some(hit(self.member_node(only)?, "function-ref", 0.9)),
                _ => None,
            },
            _ => match entry.op {
                Op::Import => self.imported((file, entry.at[0]), &entry.name),
                Op::Object if self.row((file, entry.at[1])).op == Op::Import => {
                    let path = &self.row((file, entry.at[1])).name;
                    let scope = (file, entry.at[0]);
                    let object = self.imported(scope, &format!("{path}$"));
                    // A class of Java holds its static members itself.
                    let class = || self.imported(scope, path);
                    object.or_else(|| entry.at.get(2).and_then(|_| class()))
                }
                Op::Object => {
                    if let Some(&call) = entry.at.get(2) {
                        let chosen = self.choice((file, call));
                        let own = |f: &Found| self.member(f.member).name == "apply";
                        if chosen.is_empty() || !chosen.iter().all(own) {
                            return None;
                        }
                    }
                    let row = (file, entry.at[1]);
                    if self.row(row).op == Op::Name {
                        let Den::Type(ty) = self.den(row) else {
                            return None;
                        };
                        return class(&ty, entry.at[0]);
                    }
                    let named = self.row(row).op == Op::Type;
                    let own = named.then(|| self.written(row)).flatten();
                    let ty = own.unwrap_or_else(|| self.ty(row));
                    let object = match &ty {
                        Ty::Own(id, _) => self.counterpart(*id).map(|o| Ty::Own(o, vec![])),
                        _ => None,
                    };
                    class(&object.unwrap_or(ty), entry.at[0])
                }
                Op::Type if self.language(file) == "scala" => {
                    let ty = self.written(id).unwrap_or_else(|| self.ty(id));
                    let ty = match &ty {
                        Ty::Own(object, _) => self.described(*object).map(|c| Ty::Own(c, vec![])),
                        _ => None,
                    }
                    .unwrap_or(ty);
                    class(&ty, entry.at[0])
                }
                // A method without parameters has no parentheses.
                Op::Name | Op::Field if site["referenceKind"] == "calls" => {
                    let node = self.member_node(&self.read(id)?)?;
                    Some(match entry.op {
                        Op::Name => exact(names, path, node),
                        _ => hit(node, "instance-method", 0.9),
                    })
                }
                Op::Member => {
                    let found = self.held(&self.ty((file, entry.at[0])), &entry.name)?;
                    class(&Ty::Own(found, vec![]), 0)
                }
                Op::Type | Op::This => class(&self.ty(id), entry.at[0]),
                Op::Name | Op::Field | Op::Captured => match self.den(id) {
                    Den::Type(ty) => class(&ty, entry.at[usize::from(entry.op == Op::Field)]),
                    // A constant whose name looks like a type.
                    Den::Value(_) if entry.op == Op::Name => {
                        let node = self.member_node(&self.variable(id)?)?;
                        Some(exact(names, path, node))
                    }
                    _ => None,
                },
                Op::New if self.language(file) == "scala" => {
                    let ty = (file, entry.at[1]);
                    let named = matches!(self.row(ty).op, Op::Type);
                    let own = named.then(|| self.written(ty)).flatten();
                    class(&own.unwrap_or_else(|| self.created(ty)), entry.at[0])
                }
                Op::New => class(&self.created((file, entry.at[1])), entry.at[0]),
                Op::Call | Op::Apply => {
                    let mut chosen = self.choice(id);
                    let library = |f: &Found| self.files[f.member.0].library;
                    if self.language(file) == "scala" && chosen.iter().all(library) {
                        // `items(0)` calls `items` and then `apply` of a library.
                        let own = match entry.op {
                            Op::Call => self.mentioned(id, (file, entry.at[0])),
                            _ => vec![],
                        };
                        let bare = |f: &&Found| self.member(f.member).is("bare");
                        if let (Some(found), true) =
                            (own.iter().find(bare), own.len() == 1 || !chosen.is_empty())
                        {
                            chosen = Rc::new(vec![found.clone()]);
                        }
                    }
                    let [only] = &chosen[..] else {
                        // `Interface { .. }` in Kotlin.
                        let ty = self.converted(id).filter(|_| chosen.is_empty())?;
                        return class(&ty, entry.at[0]);
                    };
                    let node = self.member_node(only)?;
                    if entry.op == Op::Apply {
                        return Some(hit(node, "instance-method", 0.9));
                    }
                    if !full.contains('.') {
                        return Some(if imported(entry.at[0], full) {
                            Hit::imported(node)
                        } else {
                            exact(names, path, node)
                        });
                    }
                    let receiver = (file, entry.at[1]);
                    let owner = self.row(receiver);
                    Some(match self.den(receiver) {
                        Den::Type(_) if imported(entry.at[0], &owner.name) => Hit::imported(node),
                        Den::Type(_) => hit(node, "qualified-name", 0.85),
                        _ => hit(node, "instance-method", 0.9),
                    })
                }
                _ => None,
            },
        }
    }
}

impl<'a> Index<'a> {
    /// The object that a call in Scala names if it means its `apply`: `a.tool(1)`. The
    /// reader has a site for `Tool(1)`.
    pub(crate) fn applied_object(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let row = site["jvm"].as_u64().filter(|r| *r != 0)?;
        let file = *self.numbers.get(path)?;
        if self.language(file) != "scala" || site["referenceKind"] != "calls" {
            return None;
        }
        let id = (file, row as usize);
        let entry = self.row(id);
        let own = |f: &Found| self.member(f.member).name == "apply";
        let written = entry.at.get(1) == Some(&0) && entry.name.starts_with(char::is_uppercase);
        if entry.op != Op::Call || written || entry.name == "apply" {
            return None;
        }
        let chosen = self.choice(id);
        if chosen.is_empty() || !chosen.iter().all(own) {
            return None;
        }
        let scope = (file, entry.at[0]);
        let named = match entry.at[1] {
            0 => self.lookup(scope, None, &entry.name),
            receiver => self.select(self.den((file, receiver)), scope, &entry.name),
        };
        let Den::Type(Ty::Own(ty, _)) = named else {
            return None;
        };
        let object = self.counterpart(ty).unwrap_or(ty);
        let node = self.class_node(&Ty::Own(object, vec![]))?;
        Some(Hit {
            node,
            strategy: "exact-match",
            confidence: 0.7,
        })
    }

    /// What an import in Java or Kotlin names besides the declaration that `resolve`
    /// gives: other overloads, and functions with the name of a class.
    pub(crate) fn overloads(&self, path: &str, site: &Value) -> Vec<Hit<'a>> {
        let Some(&file) = self.numbers.get(path) else {
            return vec![];
        };
        let java = self.language(file) == "java";
        if self.language(file) == "scala" || site["referenceKind"] != "imports" {
            return vec![];
        }
        let Some(row) = site["jvm"].as_u64() else {
            return vec![];
        };
        let entry = self.row((file, row as usize));
        let Some((owner, name)) = entry.name.rsplit_once('.') else {
            return vec![];
        };
        let mut found = match java {
            true => vec![],
            false => self.globals(file, owner, name),
        };
        if found.is_empty() {
            let Den::Type(ty @ Ty::Own(owner, _)) = self.path(file, owner) else {
                return vec![];
            };
            for kind in ["method", "field"] {
                found.extend(self.members(&ty, name, kind).0);
            }
            if java {
                found.retain(|f| self.member(f.member).is("static"));
                found = self.visible(found, (file, 0));
            } else {
                found.retain(|f| f.owner == Some(owner));
            }
        }
        if found.is_empty() {
            return vec![];
        }
        let first = self.resolve(&Names::default(), path, site);
        let first = first.map(|hit| &hit.node["id"]);
        let nodes = found.iter().filter_map(|f| self.member_node(f));
        nodes
            .filter(|n| Some(&n["id"]) != first)
            .map(Hit::imported)
            .collect()
    }

    /// Class, object or member that an import in Scala names.
    fn imported(&self, scope: (usize, usize), path: &str) -> Option<Hit<'a>> {
        let file = scope.0;
        let relative = self.relative(scope, path);
        let path = relative.as_deref().unwrap_or(path);
        if let Some(path) = path.strip_suffix("._") {
            if let Den::Type(ty) = self.reach(scope, &self.objective(file, path)) {
                return self.class_node(&ty).map(Hit::imported);
            }
        }
        let path = path.strip_suffix("._").unwrap_or(path);
        if let Some(alias) = self.alias(file, path) {
            return self.class_node(&Ty::Own(alias, vec![])).map(Hit::imported);
        }
        for path in [path.to_owned(), format!("{path}$")] {
            if let Den::Type(ty) = self.reach(scope, &path) {
                return self.class_node(&ty).map(Hit::imported);
            }
        }
        let (owner, name) = path.rsplit_once('.')?;
        if let Some(found) = self.global(file, owner, name) {
            return self.member_node(&found).map(Hit::imported);
        }
        let ty = match self.reach(scope, &self.objective(file, owner)) {
            Den::Type(ty) | Den::Value(ty) => ty,
            _ => return None,
        };
        if let Ty::Own(id, _) = &ty {
            if let Some(found) = self.nested_type(*id, name) {
                return self.class_node(&Ty::Own(found, vec![])).map(Hit::imported);
            }
        }
        let mut found = self.members(&ty, name, "method").0;
        found.extend(self.members(&ty, name, "field").0);
        let first = found.iter().min_by_key(|f| (f.owner, f.member))?;
        self.member_node(first).map(Hit::imported)
    }

    /// Type that a name in Scala stands for, where an alias is given itself.
    fn written(&self, id: (usize, usize)) -> Option<Ty> {
        let row = self.row(id);
        let scope = (id.0, row.at[0]);
        let Some((owner, name)) = row.name.rsplit_once('.') else {
            return Some(self.meant(scope, &row.name));
        };
        let mut found = Den::Nothing;
        for (at, part) in owner.split('.').enumerate() {
            found = match at {
                0 => self.lookup(scope, None, part),
                _ => self.select(found, scope, part),
            };
        }
        match found {
            Den::Type(ty) | Den::Value(ty) => self.held(&ty, name).map(|t| Ty::Own(t, vec![])),
            Den::Package(package) => {
                let alias = self.alias(id.0, &format!("{package}.{name}"))?;
                Some(Ty::Own(alias, vec![]))
            }
            _ => None,
        }
    }
}

/// Reference confidence for an exact-name match within the caller's directory.
fn exact<'a>(names: &Names<'a>, path: &str, node: &'a Value) -> Hit<'a> {
    let name = node["name"].as_str().unwrap_or_default();
    let confidence = if names.get(name).map_or(0, Vec::len) == 1 {
        0.9
    } else if path.matches('/').count() > 1 {
        0.7
    } else {
        0.4
    };
    Hit {
        node,
        strategy: "exact-match",
        confidence,
    }
}
