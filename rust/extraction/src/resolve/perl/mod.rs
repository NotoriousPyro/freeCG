// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration a name of Perl means.
//!
//! A function belongs to a package. It is the one that the package declares, or one that it
//! imports by name, by tag or by default. A method is looked up as Perl does: in the class,
//! its roles and its parents. The class of a receiver is known if it is written, is the
//! invocant, or comes from calls whose results are known. Otherwise there is no link.

use super::{list, loads::Loads, Hit};
use crate::files::{FastMap, FastSet, Files};
use crate::sheet::{folder, join};
use crate::value::Value;

/// How many calls and packages one name is followed through.
const DEPTH: usize = 12;

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    nodes: &'a [Value],
    test: bool,
}

#[derive(Clone, Copy)]
struct Sub<'a> {
    file: usize,
    package: &'a str,
    row: &'a Value,
}

type Place = (usize, usize);

pub(super) struct Index<'a> {
    files: Vec<File<'a>>,
    at: FastMap<&'a str, usize>,
    packages: FastMap<&'a str, Vec<Place>>,
    subs: FastMap<(&'a str, &'a str), Vec<Sub<'a>>>,
    /// Files by the last part of their path.
    names: FastMap<&'a str, Vec<usize>>,
    /// Packages by the class or role that they name as a parent.
    below: FastMap<&'a str, Vec<Place>>,
    loads: Loads,
}

/// A class, seen from a file.
type Seen<'a> = (usize, &'a str);

fn tested(path: &str) -> bool {
    path.ends_with(".t")
        || path
            .split('/')
            .any(|p| matches!(p, "t" | "xt" | "tests" | "test"))
}

fn texts(value: &Value) -> impl Iterator<Item = &str> {
    list(value).filter_map(Value::as_str)
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

/// Whether the last parts of a path are `rest`.
fn ends(path: &str, rest: &str) -> bool {
    path.strip_suffix(rest)
        .is_some_and(|before| before.is_empty() || before.ends_with('/'))
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            files: Vec::new(),
            at: FastMap::default(),
            packages: FastMap::default(),
            subs: FastMap::default(),
            names: FastMap::default(),
            below: FastMap::default(),
            loads: Loads::default(),
        };
        for (path, file) in files.iter() {
            let facts = &file["perl"];
            if !facts.is_object() {
                continue;
            }
            let at = index.files.len();
            index.at.insert(path, at);
            let name = path.rsplit('/').next().unwrap_or(path);
            index.names.entry(name).or_default().push(at);
            index.files.push(File {
                path,
                facts,
                nodes: file["nodes"].as_array().map_or(&[], Vec::as_slice),
                test: tested(path),
            });
            for (i, package) in list(&facts["packages"]).enumerate() {
                if let Some(name) = package["name"].as_str() {
                    index.packages.entry(name).or_default().push((at, i));
                }
                for up in texts(&package["isa"]).chain(texts(&package["roles"])) {
                    index.below.entry(up).or_default().push((at, i));
                }
            }
            for row in list(&facts["subs"]) {
                let package = &facts["packages"][number(&row[0])]["name"];
                if let (Some(package), Some(name)) = (package.as_str(), row[1].as_str()) {
                    let known = index.subs.entry((package, name)).or_default();
                    known.push(Sub {
                        file: at,
                        package,
                        row,
                    });
                }
            }
        }
        index.loads = Loads::new(index.files.len());
        for at in 0..index.files.len() {
            for load in list(&index.files[at].facts["loads"]) {
                let found = match load.as_str() {
                    Some(name) => index.module(at, name),
                    None => load[0].as_str().and_then(|path| index.file(at, path)),
                };
                if let Some(found) = found {
                    index.loads.add(at, found);
                }
            }
        }
        index
    }

    /// The file that Perl would find under a relative path.
    fn file(&self, from: usize, path: &str) -> Option<usize> {
        let own = &self.files[from];
        let path = path.trim_start_matches("./");
        let name = path.rsplit('/').next()?;
        let all = self.names.get(name)?;
        let rest = path.trim_start_matches("../");
        let fit = |at: &&usize| {
            let file = &self.files[**at];
            ends(file.path, rest) && (own.test || !file.test)
        };
        let all: Vec<usize> = all.iter().filter(fit).copied().collect();
        if let [one] = all[..] {
            return Some(one);
        }
        let here = folder(own.path);
        let mut folders = Vec::new();
        for row in list(&own.facts["libraries"]) {
            let Some(path) = row[0].as_str() else {
                continue;
            };
            let base = if row[1] == true { here } else { "" };
            folders.extend(join(base, path));
        }
        // The library that the file itself is in.
        let mut up = here;
        while !up.is_empty() {
            folders.push(up.to_owned());
            folders.push(format!("{up}/lib"));
            up = folder(up);
        }
        folders.extend(["lib".to_owned(), String::new()]);
        folders.iter().find_map(|folder| {
            let whole = join(folder, path)?;
            all.iter().copied().find(|at| self.files[*at].path == whole)
        })
    }

    /// The file of a module. `A/Config.pm` is not the module `Config`.
    fn module(&self, from: usize, name: &str) -> Option<usize> {
        let found = self.file(from, &format!("{}.pm", name.replace("::", "/")))?;
        let own = self.packages.get(name)?;
        own.iter().any(|p| p.0 == found).then_some(found)
    }

    /// Where a package is declared, the most likely place first.
    fn places(&self, from: usize, name: &str) -> Vec<Place> {
        let Some(all) = self.packages.get(name) else {
            return Vec::new();
        };
        let own = |place: &&Place| place.0 == from;
        if name == "main" {
            let loaded = self.loads.loaded(from);
            let mut found: Vec<_> = all.iter().filter(own).copied().collect();
            let others = all.iter().filter(|p| p.0 != from && loaded.contains(&p.0));
            found.extend(others.filter(|p| !self.files[p.0].test || self.files[from].test));
            return found;
        }
        let mut found: Vec<_> = all.iter().filter(own).copied().collect();
        if let Some(module) = self.module(from, name) {
            let start = self.files[module].path;
            let rest = name.len() + ".pm".len() - name.matches("::").count();
            let library = &start[..start.len().saturating_sub(rest)];
            found.extend(all.iter().filter(|p| p.0 == module && p.0 != from));
            // A package can go on in other files of the library.
            let part = |p: &&Place| {
                let file = &self.files[p.0];
                p.0 != from && p.0 != module && file.path.starts_with(library) && !file.test
            };
            if found.iter().any(|p| p.0 == module) {
                found.extend(all.iter().filter(part));
                return found;
            }
        }
        if !found.is_empty() {
            return found;
        }
        let loaded = self.loads.loaded(from);
        found.extend(all.iter().filter(|p| loaded.contains(&p.0)));
        if found.is_empty() {
            let seen = |p: &&Place| self.files[from].test || !self.files[p.0].test;
            found.extend(all.iter().filter(seen));
            if found.iter().any(|p| p.0 != found[0].0) {
                return Vec::new();
            }
        }
        found
    }

    /// A sub that one of the places declares. The last one of a file counts.
    fn declared(&self, places: &[Place], package: &str, name: &str) -> Option<Sub<'a>> {
        let all = self.subs.get(&(package, name))?;
        places.iter().find_map(|place| {
            let mut own = all.iter().rev();
            own.find(|sub| sub.file == place.0).copied()
        })
    }

    fn row(&self, place: Place) -> &'a Value {
        &self.files[place.0].facts["packages"][place.1]
    }

    /// A function by its name in a package, with those that it imports.
    fn function(&self, from: usize, package: &str, name: &str, depth: usize) -> Option<Sub<'a>> {
        if depth == 0 {
            return None;
        }
        let places = self.places(from, package);
        if let Some(own) = self.declared(&places, package, name) {
            return Some(own);
        }
        for place in &places {
            let mut same = list(&self.row(*place)["aliases"]).filter(|a| a[0] == name);
            if let Some(alias) = same.next() {
                // One of two is taken when it runs.
                if same.next().is_none() {
                    let package = &self.files[place.0].facts["packages"][number(&alias[2])];
                    let other = alias[1].as_str()?;
                    return self.named(place.0, package["name"].as_str()?, other, depth - 1);
                }
                return None;
            }
        }
        for place in &places {
            // The last import of a name counts.
            let imports = self.row(*place)["imports"].as_array();
            for import in imports.into_iter().flatten().rev() {
                let Some(module) = import[0].as_str() else {
                    continue;
                };
                let written = texts(&import[1]).any(|n| n.trim_start_matches('&') == name);
                if !written && !self.exports(place.0, module, &import[1], name) {
                    continue;
                }
                let found = self.function(place.0, module, name, depth - 1);
                if found.is_some() || written {
                    return found;
                }
            }
        }
        None
    }

    /// Whether `use MODULE LIST` imports a name that is not in the list.
    fn exports(&self, from: usize, module: &str, names: &Value, name: &str) -> bool {
        let has = |list: &Value| texts(list).any(|n| n == name);
        self.places(from, module).iter().any(|place| {
            let row = self.row(*place);
            if names.is_null() {
                return has(&row["default"]);
            }
            let mut tags = texts(names).filter_map(|n| n.strip_prefix(':'));
            tags.any(|tag| {
                let listed = list(&row["tags"]).find(|t| t[0] == tag);
                match listed {
                    Some(listed) if list(&listed[1]).next().is_some() => has(&listed[1]),
                    _ if tag.eq_ignore_ascii_case("all") => {
                        has(&row["allowed"]) || has(&row["default"])
                    }
                    _ => tag == "DEFAULT" && has(&row["default"]),
                }
            })
        })
    }

    /// A function by a name that can have its package.
    fn named(&self, from: usize, package: &str, name: &str, depth: usize) -> Option<Sub<'a>> {
        match name.rsplit_once("::") {
            Some(("", name)) => self.function(from, "main", name, depth),
            Some((package, name)) => self.function(from, package, name, depth),
            None => self.function(from, package, name, depth),
        }
    }

    /// The class, its roles and its parents, in the order of the lookup.
    fn line(&self, start: Seen<'a>) -> Vec<(Seen<'a>, Vec<Place>)> {
        let mut found: Vec<(Seen, Vec<Place>)> = Vec::new();
        let mut open = vec![start];
        while let Some(class) = open.pop() {
            if found.len() > 64 || found.iter().any(|(f, _)| f.1 == class.1) {
                continue;
            }
            let places = self.places(class.0, class.1);
            let mut next = Vec::new();
            for key in ["roles", "isa"] {
                for place in &places {
                    next.extend(texts(&self.row(*place)[key]).map(|name| (place.0, name)));
                }
            }
            open.extend(next.into_iter().rev());
            found.push((class, places));
        }
        found
    }

    fn method(&self, class: Seen<'a>, name: &str) -> Option<Sub<'a>> {
        let line = self.line(class);
        let mut all = line.iter();
        all.find_map(|(class, places)| self.inherited(*class, places, name))
    }

    /// A method that a class has itself.
    fn inherited(&self, class: Seen<'a>, places: &[Place], name: &str) -> Option<Sub<'a>> {
        self.declared(places, class.1, name).or_else(|| {
            let alias = |p: &Place| list(&self.row(*p)["aliases"]).any(|a| a[0] == name);
            let known = places.iter().any(alias);
            known.then(|| self.function(class.0, class.1, name, 3))?
        })
    }

    fn above(&self, class: Seen<'a>, name: &str) -> Option<Sub<'a>> {
        let line = self.line(class);
        let mut all = line.iter().skip(1);
        all.find_map(|(class, places)| self.inherited(*class, places, name))
    }

    /// The method of a class below, if only one has it. A role or an abstract class calls
    /// what others have to declare.
    fn beneath(&self, class: Seen<'a>, name: &str) -> Option<Sub<'a>> {
        let mut seen = FastSet::default();
        let mut open = vec![class.1];
        let mut found: Option<Sub> = None;
        while let Some(up) = open.pop() {
            for place in self.below.get(up).into_iter().flatten() {
                if !seen.insert(*place) || seen.len() > 400 {
                    continue;
                }
                if self.files[place.0].test && !self.files[class.0].test {
                    continue;
                }
                let own = self.row(*place)["name"].as_str()?;
                match self.declared(&[*place], own, name) {
                    Some(_) if found.is_some() => return None,
                    Some(sub) => found = Some(sub),
                    None => open.push(own),
                }
            }
        }
        found
    }

    /// The class of a value, from where it starts and the methods called on it.
    fn class(
        &self,
        from: usize,
        package: &'a str,
        value: &'a Value,
        invocant: Option<Seen<'a>>,
        depth: usize,
    ) -> Option<Seen<'a>> {
        if depth == 0 {
            return None;
        }
        let base = value[0].as_str()?;
        let result = |sub: Sub<'a>, class: Option<Seen<'a>>| {
            self.class(sub.file, sub.package, &sub.row[3], class, depth - 1)
        };
        let mut class = match base.strip_prefix('&') {
            Some(name) => result(self.named(from, package, name, DEPTH)?, None)?,
            None if base == "$" => invocant?,
            None if self.packages.contains_key(base) => (from, base),
            // `app->routes` calls the sub `app`.
            None => match self.named(from, package, base, DEPTH) {
                Some(sub) => result(sub, None)?,
                None => (from, base),
            },
        };
        for step in texts(&value[1]) {
            let (name, given) = match step.strip_suffix('+') {
                Some(name) => (name, true),
                None => (step, false),
            };
            let found = match name.strip_prefix("SUPER::") {
                Some(name) => self.above((from, package), name),
                None => self.method(class, name),
            };
            let next = match found {
                Some(sub) if given && sub.row[4] == 2 => Some(class),
                Some(sub) => result(sub, Some(class)),
                None => None,
            };
            class = match next {
                Some(next) => next,
                // A constructor gives its class.
                None if name == "new" => class,
                None => return None,
            };
        }
        Some(class)
    }

    fn node(&self, file: usize, node: &Value) -> Option<&'a Value> {
        self.files[file].nodes.get(node.as_u64()? as usize)
    }

    pub fn resolve(&self, path: &str, site: &'a Value) -> Option<Hit<'a>> {
        let from = *self.at.get(path)?;
        let name = site["referenceName"].as_str()?;
        let own = &self.files[from].facts["packages"][number(&site["package"])]["name"];
        let package = own.as_str()?;
        let sub = match site["want"].as_str()? {
            "sub" => self.named(from, package, name, DEPTH)?,
            "import" => self.function(from, site["module"].as_str()?, name, DEPTH)?,
            "super" => self.above((from, package), name)?,
            "method" => {
                let value = &site["class"];
                let class = self.class(from, package, value, Some((from, package)), DEPTH)?;
                let below = || self.beneath(class, name).filter(|_| value[0] == "$");
                self.method(class, name).or_else(below)?
            }
            "class" => {
                let places = self.places(from, name);
                let mut nodes = places.iter().map(|p| (p.0, &self.row(*p)["node"]));
                let node = nodes.find_map(|(file, node)| self.node(file, node))?;
                return Some(Hit::qualified(node));
            }
            want => {
                let found = match want {
                    "module" => self.module(from, name)?,
                    _ => self.file(from, site["path"].as_str()?)?,
                };
                let node = self.files[found].nodes.first();
                return node.filter(|_| found != from).map(Hit::qualified);
            }
        };
        self.node(sub.file, &sub.row[2]).map(Hit::qualified)
    }
}

#[cfg(test)]
mod tests;
