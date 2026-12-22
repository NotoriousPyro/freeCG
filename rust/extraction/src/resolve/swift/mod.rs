// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Swift names, types and calls.
//!
//! `facts` reads declarations and expressions, the evaluator shared with C# computes
//! them. This module knows modules: the targets of `Package.swift`, else directories.
//! A name means a member of the types around it, inherited ones included, then the
//! module, what it imports, and last the standard library. Extensions add to the type
//! that they extend. Argument labels select between overloads.

mod facts;

use super::csharp::nominal::{is_type, rows, text, Cand, Id, Index, Rules, Ty, Val, ANY};
use super::{Files, Hit, Names};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

static STUB: LazyLock<Value> = LazyLock::new(|| {
    let mut file = json!({"unresolvedReferences":[]});
    facts::annotate(&mut file, include_str!("stubs.swift"));
    file
});

/// `Package.swift` also gives the directories of modules.
pub(crate) fn annotate(file: &mut Value, path: &str, src: &str) {
    facts::annotate(file, src);
    if path == "Package.swift" || path.ends_with("/Package.swift") {
        file["targets"] = targets(src).into();
    }
}

/// Name and directory of the targets that a manifest lists.
fn targets(src: &str) -> Vec<Value> {
    let mut found = Vec::new();
    for (at, _) in src.match_indices("arget(") {
        let own = &src[at + "arget(".len()..];
        let mut depth = 1;
        let end = own.find(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            depth == 0
        });
        let own = &own[..end.unwrap_or(own.len())];
        // Dependencies have names as well, but behind the one of the target.
        let value = |label: &str| {
            let (_, rest) = own.split_once(label)?;
            let (_, rest) = rest.split_once('"')?;
            rest.split_once('"').map(|(value, _)| value)
        };
        let Some(name) = value("name:") else {
            continue;
        };
        let test = src[..at].ends_with("testT");
        let usual = format!("{}/{name}", if test { "Tests" } else { "Sources" });
        let path = value(" path:").map_or(usual, |p| p.trim_matches('/').to_owned());
        found.push(json!([name, path]));
    }
    found
}

#[derive(Default)]
struct Module<'a> {
    names: HashMap<&'a str, Vec<Id>>,
    /// Modules of the project that some file imports, and those that are passed on.
    imports: BTreeSet<usize>,
    exports: BTreeSet<usize>,
}

#[derive(Default)]
struct Modules<'a> {
    /// Module of each file.
    of: Vec<usize>,
    all: Vec<Module<'a>>,
    /// Modules by name, and what a file imports.
    named: HashMap<String, Vec<usize>>,
    imports: Vec<BTreeSet<usize>>,
    /// Modules whose extensions a module sees.
    seen: Vec<HashSet<usize>>,
    /// Types that functions declare.
    inner: HashMap<(Id, &'a str), Vec<Id>>,
    /// Types from outside that the project extends.
    outside: HashMap<String, usize>,
}

/// Directory and name of the module without a manifest.
fn guess(path: &str) -> (String, String) {
    let folders: Vec<_> = path.split('/').collect();
    let folders = &folders[..folders.len() - 1];
    let roots = [
        "Sources",
        "Source",
        "Tests",
        "Examples",
        "Benchmarks",
        "Plugins",
    ];
    let at = folders.iter().position(|f| roots.contains(f));
    let own = match at {
        Some(at) => &folders[..(at + 2).min(folders.len())],
        None => &folders[..folders.len().min(1)],
    };
    let name = own.iter().rfind(|f| !roots[..2].contains(f));
    (
        own.join("/"),
        name.map_or(String::new(), |n| (*n).to_owned()),
    )
}

/// Module names are identifiers.
fn identifier(name: &str) -> String {
    name.replace(|c: char| !c.is_alphanumeric(), "_")
}

fn modules(files: &Files) -> BTreeMap<&str, (String, String)> {
    let mut targets = Vec::new();
    for (path, file) in files.iter().filter(|(p, _)| p.ends_with("Package.swift")) {
        let root = path
            .rsplit_once('/')
            .map_or(String::new(), |(root, _)| format!("{root}/"));
        for own in rows(&file["targets"]) {
            targets.push((format!("{root}{}", text(&own[1])), text(&own[0])));
        }
    }
    let swift = files.keys().filter(|p| p.ends_with(".swift"));
    let of = |path: &String| {
        let own = targets.iter().filter(|(folder, _)| {
            path.strip_prefix(folder.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        });
        match own.max_by_key(|(folder, _)| folder.len()) {
            Some((folder, name)) => (folder.clone(), (*name).to_owned()),
            None => guess(path),
        }
    };
    swift.map(|path| (path.as_str(), of(path))).collect()
}

/// Name with the types around it. An extension stands for what it extends.
fn qualified(facts: &Value, row: usize) -> String {
    let def = &facts["defs"][row];
    let own = match def["e"].as_u64() {
        Some(ty) => text(&facts["rows"][ty as usize][2]),
        None => text(&def["n"]),
    };
    match def["p"].as_u64() {
        Some(owner) => format!("{}.{own}", qualified(facts, owner as usize)),
        None => own.to_owned(),
    }
}

pub(super) struct Swift<'a>(Index<'a>);

pub(super) fn index(files: &Files) -> Swift<'_> {
    let folders = modules(files);
    // Variants of a type under `#if` are one type.
    let mut index = Index::new(files, "swift", &STUB, |index, (file, row)| {
        let (path, facts) = (index.files[file].path, index.files[file].facts);
        let def = &facts["defs"][row];
        let folder = if def["f"] == true {
            path
        } else {
            &folders.get(path)?.0
        };
        let mut owners = index.around(file, Some(row)).skip(1);
        let local = owners.any(|o| !is_type(text(&index.def(o)["k"])));
        (def["k"] != "ext" && !local).then(|| format!("{folder}\n{}", qualified(facts, row)))
    });
    let mut modules = Modules::default();
    let mut numbers = HashMap::new();
    for file in &index.files {
        let (folder, name) = folders.get(file.path).cloned().unwrap_or_default();
        let next = modules.all.len();
        let number = *numbers.entry(folder).or_insert(next);
        if number == next {
            modules.all.push(Module::default());
            modules
                .named
                .entry(identifier(&name))
                .or_default()
                .push(number);
        }
        modules.of.push(number);
    }
    for (number, file) in index.files.iter().enumerate() {
        let own = modules.of[number];
        let mut imports = BTreeSet::new();
        for import in rows(&file.facts["uses"]) {
            for &to in modules.named.get(text(&import[0])).into_iter().flatten() {
                imports.insert(to);
                modules.all[own].imports.insert(to);
                if import[1] == true {
                    modules.all[own].exports.insert(to);
                }
            }
        }
        modules.imports.push(imports);
        for (row, def) in rows(&file.facts["defs"]).enumerate() {
            let owner = index.owner((number, row));
            if owner.is_some_and(|o| index.type_at(o).is_none()) && is_type(text(&def["k"])) {
                let key = (owner.unwrap_or_default(), text(&def["n"]));
                modules.inner.entry(key).or_default().push((number, row));
            }
            if owner.is_none() && def["k"] != "ext" {
                let list = modules.all[own].names.entry(text(&def["n"])).or_default();
                list.push((number, row));
            }
        }
    }
    for number in 0..modules.all.len() {
        // Extensions of indirect imports are visible as well.
        let mut seen = HashSet::from([number]);
        let mut next = vec![number];
        while let Some(at) = next.pop() {
            next.extend(modules.all[at].imports.iter().filter(|m| seen.insert(**m)));
        }
        modules.seen.push(seen);
    }
    for file in 0..modules.imports.len() {
        let mut next: Vec<_> = modules.imports[file].iter().copied().collect();
        while let Some(at) = next.pop() {
            for &more in &modules.all[at].exports {
                if modules.imports[file].insert(more) {
                    next.push(more);
                }
            }
        }
    }
    attach(&mut index, &mut modules);
    Swift(index.with(modules))
}

/// Give extensions to their types.
fn attach(index: &mut Index<'_>, modules: &mut Modules<'_>) {
    // Types by module and name, first those that have no owner in an extension.
    let mut known: HashMap<(usize, String), usize> = HashMap::new();
    let mut open = Vec::new();
    for (number, ty) in index.types.iter().enumerate() {
        let (file, row) = ty.parts[0];
        let name = qualified(index.files[file].facts, row);
        match ty.kind {
            "ext" => open.push((number, file, name)),
            _ => {
                known.entry((modules.of[file], name)).or_insert(number);
            }
        }
    }
    let stub = modules.of[0];
    for (extension, file, name) in open {
        let own = modules.of[file];
        let near = std::iter::once(&own).chain(&modules.imports[file]);
        let find = |name: &str| {
            let mut near = near.clone();
            near.find_map(|m| known.get(&(*m, name.to_owned())))
                .copied()
        };
        // `Module.Type` and `Foundation.Data`
        let last = name.split_once('.').map(|(_, rest)| rest);
        let known = find(&name)
            .or_else(|| find(last?))
            .or_else(|| known.get(&(stub, standard(&name).to_owned())).copied())
            .or_else(|| known.get(&(stub, last?.to_owned())).copied());
        let target = known.or_else(|| modules.outside.get(&name).copied());
        match target {
            Some(target) if index.types[target].kind == "alias" => {}
            Some(target) => index.extend(extension, target),
            None => {
                index.types[extension].kind = "class";
                index.types[extension].opaque = true;
                modules.outside.insert(name, extension);
            }
        }
    }
}

/// Names of the standard library that the evaluator knows differently.
fn standard(name: &str) -> &str {
    match name {
        "Optional" => "Nullable",
        "NSString" => "String",
        _ => name,
    }
}

impl<'a> Swift<'a> {
    pub fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        self.0.resolve(files, names, path, site)
    }
}

impl<'a> Modules<'a> {
    /// Declarations at the top of a module.
    fn top(
        &self,
        index: &Index<'a>,
        module: usize,
        file: usize,
        name: &str,
        types: bool,
    ) -> Vec<Cand> {
        let own = self.all[module].names.get(name).into_iter().flatten();
        let cand = |&def| Cand {
            def,
            bind: vec![],
            depth: 0,
            extends: false,
        };
        own.filter(|id| !types || is_type(text(&index.def(**id)["k"])))
            .map(cand)
            .filter(|c| self.visible(index, file, c.def))
            .collect()
    }
}

impl<'a> Rules<'a> for Modules<'a> {
    fn name(
        &self,
        index: &Index<'a>,
        file: usize,
        def: Option<usize>,
        name: &str,
        _: usize,
        types: bool,
    ) -> Val {
        for id in index.around(file, def) {
            if rows(&index.def(id)["g"]).any(|g| g[0] == name) && index.type_at(id).is_none() {
                return Val::Type(Ty::Param(id, name.to_owned()));
            }
            let Some(ty) = index.type_at(id) else {
                if let Some(own) = self.inner.get(&(id, name)) {
                    let own = own.iter().filter_map(|id| index.type_at(*id));
                    return match own.collect::<Vec<_>>()[..] {
                        [ty] => Val::Type(Ty::Own(ty, vec![])),
                        _ => Val::None,
                    };
                }
                continue;
            };
            let first = index.types[ty].parts[0];
            if index.types[ty].generics.contains(&name) {
                return Val::Type(Ty::Param(first, name.to_owned()));
            }
            let mut found = match index.bare() {
                true => index.own(ty, name),
                false => index.members(&index.itself(ty), name, false).0,
            };
            found.retain(|c| {
                self.visible(index, file, c.def)
                    && (!types || is_type(text(&index.def(c.def)["k"])))
            });
            if !found.is_empty() {
                return index.group(found, ANY);
            }
        }
        let found = self.top(index, self.of[file], file, name, types);
        if !found.is_empty() {
            return index.group(found, ANY);
        }
        let mut found = Vec::new();
        for &module in &self.imports[file] {
            found.extend(self.top(index, module, file, name, types));
        }
        if !found.is_empty() {
            return index.group(found, ANY);
        }
        if self.named.contains_key(name) {
            return Val::Space(name.to_owned());
        }
        let found = self.top(index, self.of[0], 0, standard(name), types);
        if !found.is_empty() {
            return index.group(found, ANY);
        }
        let outside = self.outside.get(name);
        outside.map_or(Val::None, |&ty| Val::Type(Ty::Own(ty, vec![])))
    }

    fn in_space(&self, index: &Index<'a>, file: usize, space: &str, name: &str, _: usize) -> Val {
        let mut found = Vec::new();
        for &module in self.named.get(space).into_iter().flatten() {
            if module == self.of[file] || self.imports[file].contains(&module) {
                found.extend(self.top(index, module, file, name, false));
            }
        }
        match found.is_empty() {
            true => Val::None,
            false => index.group(found, ANY),
        }
    }

    fn extensions(&self, _: &Index<'a>, _: Id, _: &str) -> Vec<Id> {
        vec![]
    }

    fn labels(&self) -> bool {
        true
    }

    fn visible(&self, index: &Index<'a>, file: usize, def: Id) -> bool {
        let own = self.of[file];
        def.0 == 0
            || def.0 == file
            || index.def(def)["f"] != true
                && (self.of[def.0] == own || self.seen[own].contains(&self.of[def.0]))
    }
}
