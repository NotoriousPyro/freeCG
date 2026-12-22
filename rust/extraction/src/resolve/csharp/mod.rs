// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! C# names, types and calls.
//!
//! `facts` reads declarations and expressions, `nominal` evaluates them. This module
//! knows which names a place can see: its own type parameters, members of the types
//! around it, then the namespaces around it with their `using` directives.

mod facts;
mod msbuild;
pub(crate) use msbuild::annotate as annotate_msbuild;
pub(super) use msbuild::{basics, Basic};
pub(in crate::resolve) mod nominal;

use super::Files;
use crate::value::{json, Value};
use nominal::{is_type, number, rows, shared, text, Id, Index, Rules, Ty, Val, ANY};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

/// Types of the framework.
pub(super) const STUBS: &str = include_str!("stubs.cs");

static STUB: LazyLock<Value> = LazyLock::new(|| {
    let mut file = json!({"unresolvedReferences":[]});
    facts::annotate(&mut file, STUBS);
    file
});

pub(crate) fn annotate(file: &mut Value, src: &str) {
    facts::annotate(file, src);
}

/// Namespaces of the framework. Projects only copy types into them for old versions
/// that lack those types, so a name there means the framework's own type.
const FRAMEWORK: [&str; 26] = [
    "System",
    "System.Buffers",
    "System.Collections",
    "System.Collections.Concurrent",
    "System.Collections.Generic",
    "System.Collections.ObjectModel",
    "System.ComponentModel",
    "System.ComponentModel.DataAnnotations",
    "System.Diagnostics",
    "System.Diagnostics.CodeAnalysis",
    "System.Globalization",
    "System.IO",
    "System.Linq",
    "System.Linq.Expressions",
    "System.Net",
    "System.Net.Http",
    "System.Numerics",
    "System.Reflection",
    "System.Runtime.CompilerServices",
    "System.Runtime.InteropServices",
    "System.Runtime.Versioning",
    "System.Security.Cryptography",
    "System.Text",
    "System.Text.RegularExpressions",
    "System.Threading",
    "System.Threading.Tasks",
];
/// Namespaces that projects only add extension methods to.
const SHARED: [&str; 4] = [
    "Microsoft.AspNetCore",
    "Microsoft.EntityFrameworkCore",
    "Microsoft.Extensions",
    "Microsoft.CodeAnalysis",
];

/// Whether a namespace has its main declarations outside the project.
fn external(space: &str) -> bool {
    let below = |own: &&str| {
        let rest = space.strip_prefix(*own);
        rest.is_some_and(|r| r.is_empty() || r.starts_with('.'))
    };
    FRAMEWORK.contains(&space) || SHARED.iter().any(below)
}

struct Using<'a> {
    /// Namespace declaration that holds the directive.
    within: Option<usize>,
    alias: Option<&'a str>,
    /// File and row of the target. An MSBuild item only has the path.
    row: Option<Id>,
    is_static: bool,
    path: Cow<'a, str>,
}

#[derive(Default)]
struct CSharp<'a> {
    /// Types by namespace and name.
    spaces: HashMap<String, HashMap<&'a str, Vec<usize>>>,
    /// All namespaces, also those that only hold others.
    known: BTreeSet<String>,
    /// Namespace of each namespace declaration, with that of its outer one.
    names: HashMap<Id, String>,
    uses: Vec<Vec<Using<'a>>>,
    /// Extension methods with their namespaces.
    extensions: HashMap<&'a str, Vec<(Id, String)>>,
}

fn join(outer: &str, name: &str) -> String {
    match outer {
        "" => name.to_owned(),
        _ => format!("{outer}.{name}"),
    }
}

/// Full name of the namespace around a declaration.
fn space(index: &Index<'_>, id: Id) -> String {
    let around: Vec<_> = index
        .around(id.0, Some(id.1))
        .filter(|i| index.def(*i)["k"] == "ns")
        .collect();
    let names = around.iter().rev().map(|i| text(&index.def(*i)["n"]));
    names.collect::<Vec<_>>().join(".")
}

pub(super) fn index(files: &Files) -> Index<'_> {
    let mut index = Index::new(files, "csharp", &STUB, |index, id| {
        let def = index.def(id);
        // Parts of one type have equal names, also the types around it.
        let own: Vec<_> = index
            .around(id.0, Some(id.1))
            .map(|i| index.def(i))
            .take_while(|d| is_type(text(&d["k"])))
            .collect();
        own.iter().all(|d| d["m"] == true).then(|| {
            let name = |d: &&Value| format!("{}`{}", text(&d["n"]), rows(&d["g"]).count());
            let names: Vec<_> = own.iter().map(name).collect();
            format!(
                "{} {} {}",
                space(index, id),
                text(&def["k"]),
                names.join("+")
            )
        })
    });
    let mut rules = CSharp::default();
    for file in 0..index.files.len() {
        let facts = index.files[file].facts;
        for (row, def) in rows(&facts["defs"]).enumerate() {
            let id = (file, row);
            let kind = text(&def["k"]);
            if kind == "ns" {
                let name = space(&index, id);
                let mut at = name.as_str();
                rules.known.insert(at.to_owned());
                while let Some((outer, _)) = at.rsplit_once('.') {
                    rules.known.insert(outer.to_owned());
                    at = outer;
                }
                if !external(&name) {
                    index.spaces.entry(name.clone()).or_default().push(id);
                }
                rules.names.insert(id, name);
            }
            if kind == "method" && nominal::has_receiver(def) {
                let space = space(&index, id);
                if file == 0 || !FRAMEWORK.contains(&space.as_str()) {
                    let list = rules.extensions.entry(text(&def["n"])).or_default();
                    list.push((id, space));
                }
            }
        }
    }
    for (number, ty) in index.types.iter().enumerate() {
        let id = ty.parts[0];
        let nested = index.owner(id).is_some_and(|o| index.def(o)["k"] != "ns");
        let space = space(&index, id);
        if id.0 != 0 && !nested && !FRAMEWORK.contains(&space.as_str()) {
            let space = rules.spaces.entry(space).or_default();
            space.entry(ty.name).or_default().push(number);
        }
    }
    let mut global: Vec<(usize, usize)> = Vec::new();
    let read = |file: usize, own: &'_ Value| Using {
        within: own[0].as_u64().map(|d| d as usize),
        alias: None,
        row: Some((file, number(&own[2]))),
        is_static: own[3] == true,
        path: "".into(),
    };
    for (file, source) in index.files.iter().enumerate() {
        let mut uses = Vec::new();
        for (at, own) in rows(&source.facts["uses"]).enumerate() {
            if own[4] == true {
                global.push((file, at));
            }
            uses.push(Using {
                alias: own[1].as_str(),
                path: text(&own[5]).into(),
                ..read(file, own)
            });
        }
        rules.uses.push(uses);
    }
    // A global directive holds for the project, which is below its directory.
    for (from, at) in global {
        let own = &index.files[from].facts["uses"][at];
        let folder = index.files[from].path.rsplit_once('/').map_or("", |p| p.0);
        let folder = folder.strip_suffix("Properties").unwrap_or(folder);
        let folder = folder.trim_end_matches('/');
        for file in 1..index.files.len() {
            let below = index.files[file].path.strip_prefix(folder);
            if file != from && below.is_some_and(|p| folder.is_empty() || p.starts_with('/')) {
                rules.uses[file].push(Using {
                    alias: own[1].as_str(),
                    path: text(&own[5]).into(),
                    ..read(from, own)
                });
            }
        }
    }
    let projects = msbuild::projects(files);
    if projects.values().any(|p| !p.is_empty()) {
        for file in 1..index.files.len() {
            for own in msbuild::of(&projects, index.files[file].path) {
                rules.uses[file].push(Using {
                    within: None,
                    alias: own.alias,
                    row: None,
                    is_static: own.is_static,
                    path: own.path.clone().into(),
                });
            }
        }
    }
    index.with(rules)
}

impl<'a> CSharp<'a> {
    fn types(&self, index: &Index<'a>, file: usize, space: &str, name: &str, arity: usize) -> Val {
        let found = self.spaces.get(space).and_then(|s| s.get(name));
        let fits = |t: &&usize| arity == ANY || index.types[**t].generics.len() == arity;
        let mut found: Vec<_> = found.into_iter().flatten().filter(fits).copied().collect();
        if arity == ANY && found.iter().any(|t| index.types[*t].generics.is_empty()) {
            found.retain(|t| index.types[*t].generics.is_empty());
        }
        // Several projects can declare the same type. The closest one is meant.
        let near = |t: usize| {
            let parts = index.types[t].parts.iter();
            let path = index.files[file].path;
            parts.map(|p| shared(path, index.files[p.0].path)).max()
        };
        let best = found.iter().map(|t| near(*t)).max();
        found.retain(|t| Some(near(*t)) == best);
        match found[..] {
            [only] => Val::Type(Ty::Own(only, vec![])),
            _ => Val::None,
        }
    }

    /// Full name of the namespace that a directive opens.
    fn opened(&self, file: usize, using: &Using<'_>) -> Option<String> {
        let mut outer = using
            .within
            .and_then(|d| self.names.get(&(file, d)))
            .map_or("", String::as_str);
        loop {
            let name = join(outer, &using.path);
            if self.known.contains(&name) {
                return Some(name);
            }
            if outer.is_empty() {
                return None;
            }
            outer = outer.rsplit_once('.').map_or("", |p| p.0);
        }
    }

    /// What an alias or a static directive names.
    fn target(&self, index: &Index<'a>, file: usize, using: &Using<'_>) -> Val {
        if let Some(row) = using.row {
            return index.eval(row);
        }
        let (space, name) = using.path.rsplit_once('.').unwrap_or(("", &using.path));
        match self.types(index, file, space, name, 0) {
            Val::None => Val::Type(Ty::Ext(using.path.to_string())),
            found => found,
        }
    }

    /// Names that the directives of one namespace declaration open.
    fn used(
        &self,
        index: &Index<'a>,
        file: usize,
        within: Option<usize>,
        name: &str,
        arity: usize,
        types: bool,
    ) -> Val {
        let mut found = Val::None;
        for using in self.uses[file].iter().filter(|u| u.within == within) {
            let value = match using.alias {
                Some(alias) if alias == name => {
                    return match self.target(index, file, using) {
                        Val::Type(Ty::Ext(path)) => Val::Type(Ty::Ext(path)),
                        value => value,
                    }
                }
                Some(_) => continue,
                None if using.is_static => {
                    let Val::Type(ty) = self.target(index, file, using) else {
                        continue;
                    };
                    let (members, _) = index.members(&ty, name, false);
                    match index.group(members, arity) {
                        Val::Group(_) if types => Val::None,
                        value => value,
                    }
                }
                None => match self.opened(file, using) {
                    Some(space) => self.types(index, file, &space, name, arity),
                    None => Val::None,
                },
            };
            if value == Val::None || value == found {
                continue;
            }
            if found != Val::None {
                return Val::None;
            }
            found = value;
        }
        found
    }
}

impl<'a> Rules<'a> for CSharp<'a> {
    fn name(
        &self,
        index: &Index<'a>,
        file: usize,
        def: Option<usize>,
        name: &str,
        arity: usize,
        types: bool,
    ) -> Val {
        for id in index.around(file, def) {
            let own = index.def(id);
            let ty = index.type_at(id);
            if matches!(arity, 0 | ANY) && rows(&own["g"]).any(|g| g[0] == name) {
                let first = ty.map_or(id, |t| index.types[t].parts[0]);
                return Val::Type(Ty::Param(first, name.to_owned()));
            }
            if let Some(ty) = ty {
                let (mut found, _) = if index.bare() {
                    (index.own(ty, name), false)
                } else {
                    index.members(&index.itself(ty), name, false)
                };
                if types {
                    found.retain(|c| index.type_at(c.def).is_some());
                }
                let value = index.group(found, arity);
                if value != Val::None {
                    return value;
                }
            }
            let Some(full) = self.names.get(&id) else {
                continue;
            };
            let outer = index.owner(id).and_then(|o| self.names.get(&o));
            let outer = outer.map_or("", String::as_str);
            let mut at = full.as_str();
            let mut first = true;
            while at != outer {
                let value = self.in_space(index, file, at, name, arity);
                if value != Val::None {
                    return value;
                }
                if std::mem::take(&mut first) {
                    let value = self.used(index, file, Some(id.1), name, arity, types);
                    if value != Val::None {
                        return value;
                    }
                }
                at = at.rsplit_once('.').map_or("", |p| p.0);
            }
        }
        let value = self.in_space(index, file, "", name, arity);
        if value != Val::None {
            return value;
        }
        let value = self.used(index, file, None, name, arity, types);
        if value != Val::None {
            return value;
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
        let found = self.types(index, file, space, name, arity);
        if found != Val::None {
            return found;
        }
        let nested = join(space, name);
        match self.known.contains(&nested) {
            true => Val::Space(nested),
            false => Val::None,
        }
    }

    fn extensions(&self, index: &Index<'a>, at: Id, name: &str) -> Vec<Id> {
        let Some(all) = self.extensions.get(name) else {
            return vec![];
        };
        let def = Some(at.1).filter(|d| *d != usize::MAX);
        let own = def.map_or(String::new(), |d| space(index, (at.0, d)));
        let uses: Vec<_> = self.uses[at.0]
            .iter()
            .filter(|u| u.alias.is_none())
            .collect();
        let opened: Vec<_> = uses.iter().filter_map(|u| self.opened(at.0, u)).collect();
        let of_static = |id: Id| {
            uses.iter().any(|u| {
                u.is_static
                    && match self.target(index, at.0, u) {
                        Val::Type(Ty::Own(ty, _)) => {
                            index.owner(id).and_then(|o| index.type_at(o)) == Some(ty)
                        }
                        _ => false,
                    }
            })
        };
        let visible = |(id, space): &&(Id, String)| {
            id.0 == 0
                || space.is_empty()
                || own == *space
                || own.starts_with(space.as_str()) && own.as_bytes()[space.len()] == b'.'
                || opened.contains(space)
                || of_static(*id)
        };
        all.iter().filter(visible).map(|e| e.0).collect()
    }
}
