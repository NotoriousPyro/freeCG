// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Import paths and the directories they stand for.
//!
//! go.mod is not part of the snapshot. A module path is accepted only if the
//! imports below it lead to packages here, and those packages declare the names
//! that the importers select from them.

use super::{exported, number, rows, text, Index, Res, Tables};
use crate::parallel;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

/// The name that a path of the standard library brings.
pub(super) fn path_name(path: &str) -> Option<&str> {
    let first = path.split('/').next().unwrap_or(path);
    LIBRARY.contains(&first).then(|| last(path))
}

/// First path elements of the standard library.
const LIBRARY: &[&str] = &[
    "C",
    "archive",
    "arena",
    "bufio",
    "bytes",
    "cmp",
    "compress",
    "container",
    "context",
    "crypto",
    "database",
    "debug",
    "embed",
    "encoding",
    "errors",
    "expvar",
    "flag",
    "fmt",
    "go",
    "hash",
    "html",
    "image",
    "index",
    "io",
    "iter",
    "log",
    "maps",
    "math",
    "mime",
    "net",
    "os",
    "path",
    "plugin",
    "reflect",
    "regexp",
    "runtime",
    "slices",
    "sort",
    "strconv",
    "strings",
    "structs",
    "sync",
    "syscall",
    "testing",
    "text",
    "time",
    "unicode",
    "unique",
    "unsafe",
    "weak",
];

fn versioned(part: &str) -> bool {
    part.strip_prefix('v')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Last element of an import path, without a major version.
fn last(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let end = parts.next().unwrap_or(path);
    if versioned(end) {
        return parts.next().unwrap_or(end);
    }
    // gopkg.in/yaml.v3
    match end.rsplit_once('.') {
        Some((name, version)) if versioned(version) => name,
        _ => end,
    }
}

fn below<'p>(path: &'p str, prefix: &str) -> Option<&'p str> {
    let rest = path.strip_prefix(prefix)?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix('/')
}

fn join(root: &str, rest: &str) -> String {
    match (root, rest) {
        ("", _) => rest.to_owned(),
        (_, "") => root.to_owned(),
        _ => format!("{root}/{rest}"),
    }
}

/// Host and owner of a module path.
fn owner(path: &str) -> String {
    path.split('/').take(2).collect::<Vec<_>>().join("/")
}

/// Importers of a path, as file and local name.
type Imports<'a> = BTreeMap<&'a str, Vec<(usize, &'a str)>>;

struct Search<'i, 'a> {
    index: &'i Tables<'i, 'a>,
    /// The package that an import of a directory reaches.
    directories: BTreeMap<&'a str, usize>,
    imports: Imports<'a>,
    /// Names selected from each unbound name of a file.
    selected: Vec<HashMap<&'a str, BTreeSet<&'a str>>>,
}

impl Search<'_, '_> {
    /// How many imports lead somewhere, and how many names were found, if the
    /// module `prefix` can live in `root`.
    fn support(&self, prefix: &str, root: &str) -> Option<(usize, usize)> {
        let (mut mapped, mut gone, mut hits, mut misses) = (0, 0, 0, 0);
        let mut names = BTreeSet::new();
        let below = self
            .imports
            .range(prefix..)
            .take_while(|(path, _)| path.starts_with(prefix))
            .filter_map(|(path, users)| Some((below(path, prefix)?, users)));
        for (rest, users) in below {
            let place = join(root, rest);
            let Some(&number) = self.directories.get(place.as_str()) else {
                gone += 1;
                continue;
            };
            mapped += 1;
            let package = &self.index.packages[number];
            for &(file, alias) in users {
                let own = &self.index.files[file];
                // A package cannot import itself.
                if own.package == number && !own.test {
                    return None;
                }
                let local = if alias.is_empty() {
                    package.name
                } else {
                    alias
                };
                for name in self.selected[file].get(local).into_iter().flatten() {
                    let found = package.decls.get(name).is_some_and(|list| {
                        list.iter().any(|(file, _)| !self.index.files[*file].test)
                    });
                    *(if found { &mut hits } else { &mut misses }) += 1;
                    names.insert(*name);
                }
            }
        }
        // Generated code and modules in other places can be missing, but then
        // many names have to agree.
        let complete = gone * 4 <= mapped || misses == 0 && names.len() >= 8;
        (hits > 0 && complete && misses * 10 <= hits).then_some((mapped, hits))
    }

    /// Module paths with the directories of their roots.
    fn modules(&self) -> Vec<(String, String)> {
        let mut named: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (place, package) in &self.directories {
            let end = place.rsplit('/').next().unwrap_or(place);
            named.entry(end).or_default().push(place);
            let name = self.index.packages[*package].name;
            if name != end {
                named.entry(name).or_default().push(place);
            }
        }
        let mut candidates: BTreeSet<(&str, &str)> = BTreeSet::new();
        for path in self.imports.keys() {
            let end = path.rsplit('/').next().unwrap_or(path);
            for place in named.get(end).into_iter().flatten() {
                // Every common ending of path and directory can be the rest.
                let (mut prefix, mut root) = (*path, *place);
                while let Some((above, part)) = prefix.rsplit_once('/') {
                    let (parent, own) = root.rsplit_once('/').unwrap_or(("", root));
                    if own != part || root.is_empty() {
                        break;
                    }
                    (prefix, root) = (above, parent);
                    candidates.insert((prefix, root));
                }
            }
            for place in named.get(last(path)).into_iter().flatten() {
                candidates.insert((path, place));
            }
        }
        let mut found = Vec::new();
        let candidates: Vec<_> = candidates.into_iter().collect();
        let support = parallel::map(&candidates, |(prefix, root)| self.support(prefix, root));
        for ((prefix, root), support) in candidates.into_iter().zip(support) {
            found.extend(support.map(|support| (support, prefix, root)));
        }
        // A longer prefix with the same support says the same.
        let best = found.iter().filter(|f| f.2.is_empty()).map(|f| f.0).max();
        let top: Vec<_> = found
            .iter()
            .filter(|f| f.2.is_empty() && Some(f.0) == best)
            .collect();
        let main = match top[..] {
            [only] => Some(only.1),
            _ => None,
        };
        let mut modules: Vec<(String, String)> = Vec::new();
        modules.extend(main.map(|prefix| (prefix.to_owned(), String::new())));
        for (support, prefix, root) in &found {
            let nested = !root.is_empty() && root.rsplit('/').next() == Some(last(prefix));
            let trusted = match main {
                Some(main) => owner(main) == owner(prefix),
                None => support.0 > 1,
            };
            let rivals = found.iter().filter(|f| f.1 == *prefix && f.2 != *root);
            if nested && trusted && rivals.map(|f| f.0).max() < Some(*support) {
                modules.push(((*prefix).to_owned(), (*root).to_owned()));
            }
        }
        modules.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
        modules
    }

    fn package(&self, modules: &[(String, String)], path: &str) -> Option<usize> {
        let vendored = format!("vendor/{path}");
        let direct = self.directories.get(vendored.as_str());
        direct
            .or_else(|| {
                modules.iter().find_map(|(prefix, root)| {
                    let place = join(root, below(path, prefix)?);
                    self.directories.get(place.as_str())
                })
            })
            .copied()
    }
}

impl<'a> Index<'_, 'a> {
    /// Resolve the imports of every file.
    pub(super) fn import(&mut self, packages: &BTreeMap<(&'a str, &'a str), usize>) {
        let mut code = vec![false; self.packages.len()];
        for file in self.files.iter().filter(|f| !f.test) {
            code[file.package] = true;
        }
        let mut choices: BTreeMap<&str, Vec<(&str, usize)>> = BTreeMap::new();
        for (&(place, name), &package) in packages.iter().filter(|(_, p)| code[**p]) {
            choices.entry(place).or_default().push((name, package));
        }
        let mut directories = BTreeMap::new();
        for (place, mut list) in choices {
            // Commands and generators beside a package carry `go:build ignore`.
            if list.len() > 1 {
                list.retain(|(name, _)| *name != "main");
            }
            if let [(_, package)] = list[..] {
                directories.insert(place, package);
            }
        }
        let mut imports: Imports<'a> = BTreeMap::new();
        let mut selected = Vec::new();
        for (number_, file) in self.files.iter().enumerate() {
            for import in rows(&file.facts["imports"]) {
                let (name, path) = (text(&import[0]), text(&import[1]));
                if !LIBRARY.contains(&path.split('/').next().unwrap_or(path)) {
                    imports.entry(path).or_default().push((number_, name));
                }
            }
            let mut names: HashMap<&str, BTreeSet<&str>> = HashMap::new();
            let table = &file.facts["rows"];
            for row in rows(table).filter(|r| r[0] == "S") {
                let owner = &table[number(&row[1])];
                let name = text(&row[2]);
                if owner[0] == "N" && exported(name) {
                    names.entry(text(&owner[1])).or_default().insert(name);
                }
            }
            selected.push(names);
        }
        let mut found: Vec<(HashMap<&'a str, Res>, Vec<Res>)> = Vec::new();
        let mut imported = HashMap::new();
        let modules_hash;
        {
            let search = Search {
                index: &self.tables,
                directories,
                imports,
                selected,
            };
            let modules = search.modules();
            let mut hash = DefaultHasher::new();
            modules.hash(&mut hash);
            modules_hash = hash.finish();
            for path in search.imports.keys() {
                let package = search.package(&modules, path);
                let own = package.map(|p| self.packages[p].name);
                imported.insert((*path).to_owned(), own.unwrap_or(last(path)).to_owned());
            }
            for file in &self.files {
                let (mut names, mut dots) = (HashMap::new(), Vec::new());
                for import in rows(&file.facts["imports"]) {
                    let (name, path) = (text(&import[0]), text(&import[1]));
                    let library = LIBRARY.contains(&path.split('/').next().unwrap_or(path));
                    let package = (!library).then(|| search.package(&modules, path)).flatten();
                    let res = match package {
                        Some(package) => Res::Package(package),
                        None => Res::External(path.to_owned()),
                    };
                    match name {
                        "_" => {}
                        "." => dots.push(res),
                        "" => {
                            let own = package.map(|p| self.packages[p].name);
                            names.insert(own.unwrap_or(last(path)), res);
                        }
                        _ => {
                            names.insert(name, res);
                        }
                    }
                }
                found.push((names, dots));
            }
        }
        for (file, (names, dots)) in self.files.iter_mut().zip(found) {
            (file.imports, file.dots) = (names, dots);
        }
        self.imported = imported;
        self.modules = modules_hash;
    }
}
