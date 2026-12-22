// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Dart names, types and calls.
//!
//! `facts` reads declarations and expressions, the evaluator shared with C# computes
//! them. This module knows libraries: files with their parts, what they import and
//! export with `show`, `hide` and prefixes, and where `package:` URIs lead. A name
//! means a member of the types around it, then the library, its imports, and last an
//! inherited member.

mod facts;
mod mend;

pub(crate) use mend::mend;

use super::csharp::nominal::{is_type, rows, shared, text, Cand, Id, Index, Rules, Ty, Val, ANY};
use super::{nodes, Files, Hit, Names};
use crate::value::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

static STUB: LazyLock<Value> = LazyLock::new(|| {
    let mut file = json!({"unresolvedReferences":[]});
    facts::annotate(&mut file, include_str!("stubs.dart"));
    file
});

/// `pubspec.yaml` gives the name for `package:` URIs.
pub(crate) fn annotate(file: &mut Value, path: &str, src: &str) {
    if path.ends_with(".dart") {
        facts::annotate(file, src);
    } else if path == "pubspec.yaml" || path.ends_with("/pubspec.yaml") {
        let mut names = src.lines().filter_map(|l| l.strip_prefix("name:"));
        if let Some(name) = names.next() {
            let name = name.split('#').next().unwrap_or_default();
            file["package"] = name.trim().trim_matches(['"', '\'']).into();
        }
    }
}

/// An import or export.
struct Link<'a> {
    /// Library, unless it is outside the project.
    to: Option<usize>,
    prefix: Option<&'a str>,
    show: Option<HashSet<&'a str>>,
    hide: HashSet<&'a str>,
}

impl Link<'_> {
    fn lets(&self, name: &str) -> bool {
        self.show.as_ref().is_none_or(|s| s.contains(name)) && !self.hide.contains(name)
    }
}

/// Names of one library. Parts share those of their library.
#[derive(Default)]
struct Library<'a> {
    names: HashMap<&'a str, Vec<Id>>,
    imports: Vec<Link<'a>>,
    exports: Vec<Link<'a>>,
}

#[derive(Default)]
struct Libraries<'a> {
    /// Library of each file.
    of: Vec<usize>,
    all: HashMap<usize, Library<'a>>,
    extensions: HashMap<&'a str, Vec<Id>>,
    /// Libraries whose exports a library can see, itself included.
    seen: RefCell<HashMap<usize, Rc<HashSet<usize>>>>,
}

pub(super) struct Dart<'a> {
    index: Index<'a>,
    /// Directory of `lib` by package name.
    packages: HashMap<&'a str, Vec<String>>,
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |p| p.0)
}

fn join(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<_> = folder.split('/').filter(|p| !p.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn packages(files: &Files) -> HashMap<&str, Vec<String>> {
    let mut found: HashMap<&str, Vec<String>> = HashMap::new();
    for (path, file) in files {
        if let Some(name) = file["package"]
            .as_str()
            .filter(|_| path.ends_with("pubspec.yaml"))
        {
            let lib = join(folder(path), "lib").unwrap_or_default();
            found.entry(name).or_default().push(lib);
        }
    }
    // Without a readable pubspec, packages are named like their directory.
    for path in files.keys().filter(|p| p.ends_with(".dart")) {
        let Some((root, _)) = path.split_once("/lib/") else {
            continue;
        };
        let name = root.rsplit('/').next().unwrap_or_default();
        found
            .entry(name)
            .or_insert_with(|| vec![format!("{root}/lib")]);
    }
    found
}

/// The project file that a URI in `path` means.
fn locate(
    files: &Files,
    packages: &HashMap<&str, Vec<String>>,
    path: &str,
    uri: &str,
) -> Option<String> {
    let Some(rest) = uri.strip_prefix("package:") else {
        let local = !uri.is_empty() && !uri.contains(':');
        return local
            .then(|| join(folder(path), uri))
            .flatten()
            .filter(|p| files.contains_key(p));
    };
    let (name, rest) = rest.split_once('/')?;
    let found = packages.get(name)?.iter();
    let found = found.filter_map(|lib| join(lib, rest));
    found
        .filter(|p| files.contains_key(p))
        .max_by_key(|p| shared(path, p))
}

pub(super) fn index(files: &Files) -> Dart<'_> {
    let packages = packages(files);
    let index = Index::new(files, "dart", &STUB, |_, _| None);
    let numbers: HashMap<&str, usize> = index
        .files
        .iter()
        .enumerate()
        .map(|(number, file)| (file.path, number))
        .collect();
    let find = |path: &str, uri: &str| {
        let found = locate(files, &packages, path, uri)?;
        numbers.get(found.as_str()).copied()
    };
    let mut libraries = Libraries {
        of: (0..index.files.len()).collect(),
        ..Libraries::default()
    };
    // `part of` names a file or the library, and `part` always names a file.
    for (number, file) in index.files.iter().enumerate() {
        for own in rows(&file.facts["uses"]) {
            let target = || find(file.path, text(&own[1]));
            match text(&own[0]) {
                "part" => {
                    if let Some(part) = target() {
                        libraries.of[part] = number;
                    }
                }
                "of" => {
                    if let Some(library) = target() {
                        libraries.of[number] = library;
                    }
                }
                _ => {}
            }
        }
    }
    for (number, file) in index.files.iter().enumerate() {
        let library = libraries.all.entry(libraries.of[number]).or_default();
        for own in rows(&file.facts["uses"]) {
            let link = || Link {
                to: find(file.path, text(&own[1])).map(|f| libraries.of[f]),
                prefix: own[2].as_str(),
                show: own[3].as_array().map(|s| s.iter().map(text).collect()),
                hide: rows(&own[4]).map(text).collect(),
            };
            match text(&own[0]) {
                "import" => library.imports.push(link()),
                "export" => library.exports.push(link()),
                _ => {}
            }
        }
        for (row, def) in rows(&file.facts["defs"]).enumerate() {
            let name = text(&def["n"]);
            match index.owner((number, row)) {
                None if def["u"] == true => {}
                None => library.names.entry(name).or_default().push((number, row)),
                Some(owner) if index.def(owner)["k"] == "ext" && def["s"] != true => {
                    libraries
                        .extensions
                        .entry(name)
                        .or_default()
                        .push((number, row));
                }
                _ => {}
            }
        }
    }
    Dart {
        index: index.with(libraries),
        packages,
    }
}

impl<'a> Dart<'a> {
    pub fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        if site["referenceKind"] != "imports" {
            return self.index.resolve(files, names, path, site);
        }
        let uri = site["referenceName"].as_str()?;
        let file = files.get(&locate(files, &self.packages, path, uri)?)?;
        Some(Hit {
            node: nodes(file).find(|n| n["kind"] == "file")?,
            strategy: "file-path",
            confidence: if uri.starts_with("package:") {
                0.7
            } else {
                0.85
            },
        })
    }
}

impl<'a> Libraries<'a> {
    fn value(&self, index: &Index<'a>, found: &[Id], types: bool) -> Val {
        let cands: Vec<_> = found
            .iter()
            .filter(|id| !types || is_type(text(&index.def(**id)["k"])))
            .map(|&def| Cand {
                def,
                bind: vec![],
                depth: 0,
                extends: false,
            })
            .collect();
        match cands.is_empty() {
            true => Val::None,
            false => index.group(cands, ANY),
        }
    }

    /// Declarations that a library offers under a name, its own first.
    fn exported(&self, library: usize, name: &str, seen: &mut HashSet<usize>) -> BTreeSet<Id> {
        let mut found = BTreeSet::new();
        let Some(own) = self.all.get(&library).filter(|_| seen.insert(library)) else {
            return found;
        };
        if let Some(own) = own.names.get(name) {
            return own.iter().copied().collect();
        }
        for link in own.exports.iter().filter(|l| l.lets(name)) {
            if let Some(to) = link.to {
                found.extend(self.exported(to, name, seen));
            }
        }
        found
    }

    fn imported(&self, library: usize, prefix: Option<&str>, name: &str) -> BTreeSet<Id> {
        let mut found = BTreeSet::new();
        for link in self.all.get(&library).map_or(&[][..], |l| &l.imports) {
            if let Some(to) = link.to.filter(|_| link.prefix == prefix && link.lets(name)) {
                found.extend(self.exported(to, name, &mut HashSet::new()));
            }
        }
        found
    }

    /// The library, its imports, and all that those export.
    fn visible(&self, library: usize) -> Rc<HashSet<usize>> {
        if let Some(found) = self.seen.borrow().get(&library) {
            return found.clone();
        }
        let mut found = HashSet::from([library]);
        let own = self.all.get(&library);
        let mut next: Vec<_> =
            own.map_or(vec![], |l| l.imports.iter().filter_map(|l| l.to).collect());
        while let Some(library) = next.pop() {
            if found.insert(library) {
                if let Some(own) = self.all.get(&library) {
                    next.extend(own.exports.iter().filter_map(|l| l.to));
                }
            }
        }
        let found = Rc::new(found);
        self.seen.borrow_mut().insert(library, found.clone());
        found
    }
}

impl<'a> Rules<'a> for Libraries<'a> {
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
            if rows(&index.def(id)["g"]).any(|g| g[0] == name) {
                return Val::Type(Ty::Param(id, name.to_owned()));
            }
            // The name of a type is not its constructor.
            let own = |ty: &usize| !types && index.types[*ty].name != name;
            if let Some(ty) = index.type_at(id).filter(own) {
                let found = index.own(ty, name);
                if !found.is_empty() {
                    return index.group(found, ANY);
                }
            }
        }
        let library = self.of[file];
        let own = self.all.get(&library).and_then(|l| l.names.get(name));
        if let Some(own) = own {
            return self.value(index, own, types);
        }
        let found = self.imported(library, None, name);
        if !found.is_empty() {
            let found: Vec<_> = found.into_iter().collect();
            return match found[..] {
                [_] => self.value(index, &found, types),
                _ => Val::None,
            };
        }
        let mut imports = self.all.get(&library).into_iter().flat_map(|l| &l.imports);
        if imports.any(|l| l.prefix == Some(name)) {
            return Val::Space(name.to_owned());
        }
        if !types && !index.bare() {
            for id in index.around(file, def) {
                let Some(ty) = index.type_at(id) else {
                    continue;
                };
                let mut receiver = index.itself(ty);
                if index.types[ty].kind == "ext" {
                    receiver = index.ty(id.0, index.def(id)["e"].as_u64().unwrap_or(0) as usize);
                }
                let (found, _) = index.members(&receiver, name, false);
                if !found.is_empty() {
                    return index.group(found, ANY);
                }
            }
        }
        let own = self.all.get(&0).and_then(|l| l.names.get(name));
        own.map_or(Val::None, |own| self.value(index, own, types))
    }

    fn in_space(&self, index: &Index<'a>, file: usize, space: &str, name: &str, _: usize) -> Val {
        let found = self.imported(self.of[file], Some(space), name);
        match found.len() {
            1 => self.value(index, &found.into_iter().collect::<Vec<_>>(), false),
            _ => Val::None,
        }
    }

    fn extensions(&self, _: &Index<'a>, at: Id, name: &str) -> Vec<Id> {
        let Some(all) = self.extensions.get(name) else {
            return vec![];
        };
        let seen = self.visible(self.of[at.0]);
        let visible = |id: &&Id| id.0 == 0 || seen.contains(&self.of[id.0]);
        all.iter().filter(visible).copied().collect()
    }

    fn overloads(&self) -> bool {
        false
    }
}
