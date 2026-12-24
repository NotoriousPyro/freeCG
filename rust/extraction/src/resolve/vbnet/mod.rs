// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! VB.NET names, types and calls.
//!
//! `facts` reads declarations and expressions, and the index in `csharp::nominal`
//! evaluates them. This module knows which names a place can see: its own type
//! parameters, members of the types around it, the namespaces around it with the members
//! of their modules, then `Imports` of the file and of the project. All names are in
//! lower case.
//!
//! `Imports` statements bind as in the generic ladder of SpannerCG's src/resolution/name-matcher.ts.

mod facts;

use super::csharp::nominal::{self, is_type, rows, shared, text, Id, Index, Rules, Ty, Val, ANY};
use super::csharp::{basics, Basic, STUBS};
use super::{file_path_hit, nodes, ranking, reachable, Files, Hit, Names};
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub(crate) use facts::annotate;

fn pool<'n, 'a>(names: &'n Names<'a>, name: &str) -> &'n [&'a Value] {
    names.get(name).map_or(&[][..], Vec::as_slice)
}

fn hit<'a>(node: &'a Value, strategy: &'static str, confidence: f64) -> Option<Hit<'a>> {
    Some(Hit {
        node,
        strategy,
        confidence,
    })
}

/// The same file first, otherwise the original order.
fn call_site_first<'a>(path: &str, mut list: Vec<&'a Value>) -> Vec<&'a Value> {
    list.sort_by_key(|n| n["filePath"] != path);
    list
}

/// A dotted `Imports` statement resolves to its own import node: the reference looks
/// up qualified names without excluding imports and prefers the same file.
fn qualified<'a>(names: &Names<'a>, path: &str, file: &'a Value, name: &str) -> Option<Hit<'a>> {
    if !name.contains("::") && !name.contains('.') {
        return None;
    }
    if let Some(local) = nodes(file).find(|n| n["qualifiedName"] == name) {
        return Some(Hit::qualified(local));
    }
    // `names` holds no import nodes, so only declarations are found elsewhere.
    let exact: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| n["kind"] != "import" && n["qualifiedName"] == name)
        .collect();
    if let [only] = exact[..] {
        return Some(Hit::qualified(only));
    }
    if let Some(&node) = exact.iter().find(|n| n["filePath"] == path) {
        return Some(Hit::qualified(node));
    }
    let last = name.rsplit([':', '.']).next().filter(|s| !s.is_empty())?;
    let partial: Vec<_> = pool(names, last)
        .iter()
        .copied()
        .filter(|n| {
            n["kind"] != "import"
                && n["qualifiedName"]
                    .as_str()
                    .is_some_and(|q| q.ends_with(name))
        })
        .collect();
    hit(
        call_site_first(path, partial).first().copied()?,
        "qualified-name",
        0.85,
    )
}

/// What an `Imports` statement refers to.
fn import<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let extension = name.rsplit_once('.').is_some_and(|(_, e)| {
        e.len() <= 4
            && e.starts_with(|c: char| c.is_ascii_alphabetic())
            && e.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    if extension || name.contains('/') {
        if let Some(found) = file_path_hit(names, path, name) {
            return Some(found);
        }
    }
    if let Some(found) = qualified(names, path, file, name) {
        return Some(found);
    }
    let candidates: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| {
            matches!(
                text(&n["kind"]),
                "namespace" | "class" | "struct" | "interface" | "enum"
            )
        })
        .filter(|n| reachable(files, path, site, n))
        .collect();
    let (node, confidence) = ranking::choose(path, "vbnet", site, &candidates)?;
    hit(node, "exact-match", confidence)
}

/// Types of the framework with the names of their members in lower case.
static STUB: LazyLock<Value> = LazyLock::new(|| {
    // Extensions of `IConvertible` are common in VB.NET.
    let source = STUBS.replace(
        " : IComparable, IComparable<",
        " : IConvertible, IComparable, IComparable<",
    );
    let source = source.replace(
        "class Enum {",
        "interface IConvertible {}\nclass Enum : IConvertible {",
    );
    let mut file = json!({"unresolvedReferences":[]});
    super::csharp::annotate(&mut file, &source);
    let count = rows(&file["nominal"]["defs"]).count();
    for at in 0..count {
        let def = &mut file["nominal"]["defs"][at];
        let low = text(&def["n"]).to_lowercase();
        if is_type(text(&def["k"])) {
            def["i"] = low.into();
        } else {
            def["n"] = facts::fold(&low).into();
        }
        for parameter in 0..rows(&def["a"]).count() {
            let low = text(&def["a"][parameter][0]).to_lowercase();
            def["a"][parameter][0] = low.into();
        }
    }
    file
});

/// Projects with the most specific directory first.
struct Projects(Vec<Basic>);

impl Projects {
    fn new(files: &Files) -> Self {
        let mut all = basics(files);
        for project in &mut all {
            project.root = project.root.to_lowercase();
            for name in &mut project.open {
                *name = name.to_lowercase();
            }
        }
        all.sort_by_key(|p| std::cmp::Reverse(p.folder.len()));
        Self(all)
    }

    /// The project that a file belongs to.
    fn of(&self, path: &str) -> Option<usize> {
        self.0.iter().position(|p| {
            let below = path.strip_prefix(p.folder.as_str());
            below.is_some_and(|rest| p.folder.is_empty() || rest.starts_with('/'))
        })
    }

    fn root(&self, path: &str) -> &str {
        self.of(path).map_or("", |p| &self.0[p].root)
    }
}

struct Import<'a> {
    alias: Option<&'a str>,
    row: Id,
    path: String,
}

struct Basics<'a> {
    projects: Projects,
    /// Project of each file.
    of: Vec<Option<usize>>,
    /// Types by namespace and name.
    spaces: HashMap<String, HashMap<&'a str, Vec<usize>>>,
    /// Modules by namespace and name of a member.
    modules: HashMap<String, HashMap<&'a str, Vec<usize>>>,
    /// All namespaces, also those that only hold others.
    known: HashSet<String>,
    imports: Vec<Vec<Import<'a>>>,
    /// Extension methods with their namespaces.
    extensions: HashMap<&'a str, Vec<(Id, String)>>,
}

fn join(outer: &str, name: &str) -> String {
    match outer {
        "" => name.to_owned(),
        _ => format!("{outer}.{name}"),
    }
}

fn outer(space: &str) -> Option<&str> {
    match space {
        "" => None,
        _ => Some(space.rsplit_once('.').map_or("", |p| p.0)),
    }
}

/// Full name of the namespace around a declaration.
fn space(index: &Index<'_>, root: &str, file: usize, def: Option<usize>) -> String {
    let mut names: Vec<_> = index
        .around(file, def)
        .map(|id| index.def(id))
        .filter(|d| d["k"] == "ns")
        .map(|d| text(&d["n"]))
        .collect();
    names.push(root);
    let mut found = String::new();
    for name in names.into_iter().rev() {
        found = match name.strip_prefix("global.") {
            Some(name) => name.to_owned(),
            None if name.is_empty() => found,
            None => join(&found, name),
        };
    }
    found
}

pub(super) fn index(files: &Files) -> Index<'_> {
    let projects = Projects::new(files);
    let index = Index::new(files, "vbnet", &STUB, |index, id| {
        // `Partial` can be missing on one part. All parts are in one project.
        let own: Vec<_> = index
            .around(id.0, Some(id.1))
            .map(|i| index.def(i))
            .take_while(|d| is_type(text(&d["k"])))
            .map(|d| format!("{}`{}", text(&d["n"]), rows(&d["g"]).count()))
            .collect();
        let path = index.files[id.0].path;
        Some(format!(
            "{:?} {} {} {}",
            projects.of(path),
            space(index, projects.root(path), id.0, Some(id.1)),
            text(&index.def(id)["k"]),
            own.join("+")
        ))
    });
    let of = index.files.iter().map(|f| projects.of(f.path)).collect();
    let mut rules = Basics {
        projects,
        of,
        spaces: HashMap::new(),
        modules: HashMap::new(),
        known: HashSet::new(),
        imports: Vec::new(),
        extensions: HashMap::new(),
    };
    for (number, ty) in index.types.iter().enumerate() {
        let id = ty.parts[0];
        if id.0 == 0 || index.owner(id).is_some_and(|o| index.def(o)["k"] != "ns") {
            continue;
        }
        let space = rules.space(&index, id.0, Some(id.1));
        if index.def(id)["x"] == true {
            let own = rules.modules.entry(space.clone()).or_default();
            for name in ty.members.keys() {
                own.entry(*name).or_default().push(number);
            }
        }
        let own = rules.spaces.entry(space).or_default();
        own.entry(ty.name).or_default().push(number);
    }
    for (file, source) in index.files.iter().enumerate() {
        for (row, def) in rows(&source.facts["defs"]).enumerate() {
            let kind = text(&def["k"]);
            if kind == "ns" {
                let mut name = rules.space(&index, file, Some(row));
                while !name.is_empty() && rules.known.insert(name.clone()) {
                    name = outer(&name).unwrap_or_default().to_owned();
                }
            }
            if kind == "method" && nominal::has_receiver(def) {
                let space = rules.space(&index, file, Some(row));
                let list = rules.extensions.entry(text(&def["n"])).or_default();
                list.push(((file, row), space));
            }
        }
        let own = rows(&source.facts["uses"]).filter(|_| file != 0);
        let own = own.map(|u| Import {
            alias: u[0].as_str(),
            row: (file, nominal::number(&u[1])),
            path: text(&u[2]).trim_start_matches("global.").to_owned(),
        });
        rules.imports.push(own.collect());
    }
    for project in &rules.projects.0 {
        let mut name = join(&project.root, "my");
        while !name.is_empty() && rules.known.insert(name.clone()) {
            name = outer(&name).unwrap_or_default().to_owned();
        }
    }
    index.with(rules)
}

impl<'a> Basics<'a> {
    fn space(&self, index: &Index<'a>, file: usize, def: Option<usize>) -> String {
        let project = self.of[file].map(|p| &self.projects.0[p]);
        space(index, project.map_or("", |p| &p.root), file, def)
    }

    /// The types that are closest to a file. Projects can declare equal names.
    fn closest(&self, index: &Index<'a>, file: usize, mut found: Vec<usize>) -> Vec<usize> {
        if found.len() > 1 {
            let near = |t: &usize| {
                let parts = index.types[*t].parts.iter();
                let path = index.files[file].path;
                parts
                    .map(|p| {
                        let own = self.of[p.0] == self.of[file];
                        (own, shared(path, index.files[p.0].path))
                    })
                    .max()
            };
            let best = found.iter().map(near).max();
            found.retain(|t| Some(near(t)) == best);
        }
        found
    }

    fn types(&self, index: &Index<'a>, file: usize, space: &str, name: &str, arity: usize) -> Val {
        let found = self.spaces.get(space).and_then(|s| s.get(name));
        let fits = |t: &&usize| arity == ANY || index.types[**t].generics.len() == arity;
        let mut found: Vec<_> = found.into_iter().flatten().filter(fits).copied().collect();
        if arity == ANY && found.iter().any(|t| index.types[*t].generics.is_empty()) {
            found.retain(|t| index.types[*t].generics.is_empty());
        }
        match self.closest(index, file, found)[..] {
            [only] => Val::Type(Ty::Own(only, vec![])),
            _ => Val::None,
        }
    }

    /// A member of a type by its name alone.
    fn shared_member(&self, index: &Index<'a>, ty: usize, name: &str, arity: usize) -> Val {
        let mut found = index.own(ty, name);
        found.retain(|c| index.def(c.def)["h"] != true);
        match found.is_empty() {
            true => Val::None,
            false => index.group(found, arity),
        }
    }

    /// Types, namespaces and members of modules in a namespace.
    fn inside(
        &self,
        index: &Index<'a>,
        file: usize,
        space: &str,
        name: &str,
        arity: usize,
        types: bool,
    ) -> Val {
        let found = self.types(index, file, space, name, arity);
        if found != Val::None {
            return found;
        }
        let nested = join(space, name);
        if self.known.contains(&nested) {
            return Val::Space(nested);
        }
        let modules = self.modules.get(space).and_then(|s| s.get(name));
        let modules = self.closest(index, file, modules.cloned().unwrap_or_default());
        if let [only] = modules[..] {
            let value = self.shared_member(index, only, name, arity);
            if !(types && matches!(value, Val::Group(_))) {
                return value;
            }
        }
        if let Some(root) = space.strip_suffix("my") {
            // The compiler makes these.
            let root = root.trim_end_matches('.');
            match name {
                "application" => return self.types(index, file, space, "myapplication", 0),
                "forms" if root == self.space(index, file, None) => {
                    return Val::Space(root.to_owned())
                }
                _ => {}
            }
        }
        Val::None
    }

    /// Names that `Imports` with this path opens.
    fn opened(
        &self,
        index: &Index<'a>,
        file: usize,
        path: &str,
        name: &str,
        arity: usize,
        types: bool,
    ) -> Val {
        if self.known.contains(path) {
            return self.inside(index, file, path, name, arity, types);
        }
        let (space, last) = path.rsplit_once('.').unwrap_or(("", path));
        match self.types(index, file, space, last, ANY) {
            Val::Type(Ty::Own(ty, _)) => match self.shared_member(index, ty, name, arity) {
                Val::Group(_) if types => Val::None,
                value => value,
            },
            _ => Val::None,
        }
    }

    fn used(&self, index: &Index<'a>, file: usize, name: &str, arity: usize, types: bool) -> Val {
        for import in &self.imports[file] {
            if import.alias == Some(name) {
                return match self.known.contains(&import.path) {
                    true => Val::Space(import.path.clone()),
                    false => index.eval(import.row),
                };
            }
        }
        let own = self.imports[file].iter().filter(|i| i.alias.is_none());
        let own: Vec<_> = own.map(|i| i.path.as_str()).collect();
        let project = self.of[file].map(|p| &self.projects.0[p]);
        let project = project.into_iter().flat_map(|p| &p.open);
        for paths in [own, project.map(String::as_str).collect()] {
            let mut found = Val::None;
            for path in paths {
                let value = self.opened(index, file, path, name, arity, types);
                if value == Val::None || value == found {
                    continue;
                }
                if found != Val::None {
                    return Val::None;
                }
                found = value;
            }
            if found != Val::None {
                return found;
            }
        }
        Val::None
    }
}

impl<'a> Rules<'a> for Basics<'a> {
    fn name(
        &self,
        index: &Index<'a>,
        file: usize,
        def: Option<usize>,
        name: &str,
        arity: usize,
        types: bool,
    ) -> Val {
        if name == "global" {
            return Val::Space(String::new());
        }
        for id in index.around(file, def) {
            let own = index.def(id);
            let ty = index.type_at(id);
            if matches!(arity, 0 | ANY) && rows(&own["g"]).any(|g| g[0] == name) {
                let first = ty.map_or(id, |t| index.types[t].parts[0]);
                return Val::Type(Ty::Param(first, name.to_owned()));
            }
            if let Some(ty) = ty {
                let mut found = match index.bare() {
                    true => index.own(ty, name),
                    false => index.members(&index.itself(ty), name, false).0,
                };
                if types {
                    found.retain(|c| index.type_at(c.def).is_some());
                }
                let value = match found.is_empty() {
                    true => Val::None,
                    false => index.group(found, arity),
                };
                if value != Val::None {
                    return value;
                }
            }
        }
        if file != 0 {
            let full = self.space(index, file, def);
            let mut at = Some(full.as_str());
            while let Some(space) = at {
                let value = self.inside(index, file, space, name, arity, types);
                if value != Val::None {
                    return value;
                }
                at = outer(space);
            }
            let value = self.used(index, file, name, arity, types);
            if value != Val::None {
                return value;
            }
        }
        match index.standard(name, arity) {
            Some(ty) => Val::Type(Ty::Own(ty, vec![])),
            None => Val::None,
        }
    }

    fn in_space(
        &self,
        index: &Index<'a>,
        file: usize,
        space: &str,
        name: &str,
        arity: usize,
    ) -> Val {
        self.inside(index, file, space, name, arity, false)
    }

    fn extensions(&self, index: &Index<'a>, at: Id, name: &str) -> Vec<Id> {
        let Some(all) = self.extensions.get(name) else {
            return vec![];
        };
        let def = Some(at.1).filter(|d| *d != usize::MAX);
        let own = self.space(index, at.0, def);
        let imports = self.imports[at.0].iter().filter(|i| i.alias.is_none());
        let project = self.of[at.0].map(|p| &self.projects.0[p]);
        let mut opened: HashSet<_> = imports.map(|i| i.path.as_str()).collect();
        opened.extend(
            project
                .into_iter()
                .flat_map(|p| &p.open)
                .map(String::as_str),
        );
        opened.extend(std::iter::successors(Some(own.as_str()), |s| outer(s)));
        let visible = |(id, space): &&(Id, String)| {
            let module = || {
                let owner = index.owner(*id).map(|o| text(&index.def(o)["n"]));
                owner.is_some_and(|o| opened.contains(join(space, o).as_str()))
            };
            id.0 == 0 || space.is_empty() || opened.contains(space.as_str()) || module()
        };
        all.iter().filter(visible).map(|e| e.0).collect()
    }

    fn basic(&self) -> bool {
        true
    }
}

/// `names` holds VB.NET declarations only.
pub(super) fn resolve<'a>(
    index: &Index<'a>,
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    site: &Value,
) -> Option<Hit<'a>> {
    match site["referenceKind"] == "imports" {
        true => import(files, names, path, files.get(path)?, site),
        false => index.resolve(files, names, path, site),
    }
}

#[cfg(test)]
mod tests;
