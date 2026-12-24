// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Links of pages, style sheets and the scripts that pages load.
//!
//! A name of a page is searched in what the page loads, as a browser does. A template has the
//! sheets and scripts of the template that it extends, and a part has those of the pages that
//! include it. A class, an id or a property leads to its declaration in each of the sheets, since
//! all of them apply. Any other name that several files declare is left out.

use crate::files::{FastMap, FastSet, Files};
use crate::resolve::Link;
use crate::sheet::{folder, join};
use crate::value::{json, Value};
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

/// Templates that include each other end here.
const DEPTH: usize = 16;

fn facts(file: &Value) -> Option<&Value> {
    ["html", "css", "dom"]
        .iter()
        .map(|key| &file[*key])
        .find(|facts| facts.is_object())
}

fn rows<'a>(facts: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    facts[key].as_array().into_iter().flatten()
}

type Set = BTreeSet<usize>;

#[derive(Default)]
struct Loads {
    /// Each with whether its names are those of the page.
    scripts: Vec<(usize, bool)>,
    sheets: Vec<usize>,
    parents: Vec<usize>,
    parts: Vec<usize>,
}

struct Index<'a> {
    files: &'a Files,
    /// The file node of each file that a page can name.
    list: Vec<(&'a str, &'a Value)>,
    at: FastMap<&'a str, usize>,
    ends: FastMap<&'a str, Vec<usize>>,
    /// Declarations by file, sort and name. `None` for two functions of one name.
    names: FastMap<(usize, &'a str, &'a str), Option<&'a Value>>,
    loads: FastMap<usize, Loads>,
    /// The templates that include a part.
    around: FastMap<usize, Vec<usize>>,
}

/// An address as a path, without what follows the path.
fn path(address: &str) -> Option<String> {
    let end = address.find(['?', '#']).unwrap_or(address.len());
    let address = &address[..end];
    if address.starts_with("//") || address.contains([':', '\\', '\n']) {
        return None;
    }
    let mut out = Vec::new();
    let mut bytes = address.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let digit = |b: Option<u8>| char::from(b?).to_digit(16);
        out.push((digit(bytes.next())? * 16 + digit(bytes.next())?) as u8);
    }
    String::from_utf8(out).ok()
}

impl<'a> Index<'a> {
    fn new(files: &'a Files) -> Self {
        let mut index = Self {
            files,
            list: Vec::new(),
            at: FastMap::default(),
            ends: FastMap::default(),
            names: FastMap::default(),
            loads: FastMap::default(),
            around: FastMap::default(),
        };
        for (path, file) in files.iter() {
            let first = file["nodes"].as_array().and_then(|nodes| nodes.first());
            let Some(node) = first.filter(|node| node["kind"] == "file") else {
                continue;
            };
            let at = index.list.len();
            index.list.push((path, node));
            index.at.insert(path, at);
            let name = path.rsplit('/').next().unwrap_or(path);
            index.ends.entry(name).or_default().push(at);
            for row in facts(file).into_iter().flat_map(|f| rows(f, "names")) {
                if let (Some(sort), Some(name), Some(node)) =
                    (row[0].as_str(), row[1].as_str(), row[2].as_u64())
                {
                    let node = &file["nodes"][node as usize];
                    index.name((at, sort, name), node);
                }
            }
        }
        for at in 0..index.list.len() {
            let file = &index.files.get(index.list[at].0);
            let page = file.filter(|f| f["html"].is_object() || f["css"].is_object());
            let Some(facts) = page.and_then(facts) else {
                continue;
            };
            let mut loads = Loads::default();
            for row in rows(facts, "loads") {
                let Some(found) = index.target(at, facts, row).filter(|found| *found != at) else {
                    continue;
                };
                match row[0].as_str() {
                    Some("sheet") => loads.sheets.push(found),
                    Some("script") => loads.scripts.push((found, true)),
                    Some("module") => loads.scripts.push((found, false)),
                    Some("parent") => loads.parents.push(found),
                    Some("part") => {
                        loads.parts.push(found);
                        index.around.entry(found).or_default().push(at);
                    }
                    _ => (),
                }
            }
            index.loads.insert(at, loads);
        }
        // Only the functions of scripts that a page loads are needed.
        let loaded: BTreeSet<usize> = (index.loads.values())
            .flat_map(|loads| loads.scripts.iter().filter(|s| s.1).map(|s| s.0))
            .collect();
        for at in loaded {
            let file = files.get(index.list[at].0);
            for node in rows(file.unwrap_or(&Value::Null), "nodes") {
                let name = node["name"].as_str().unwrap_or_default();
                let top = node["qualifiedName"] == name;
                if top && matches!(node["kind"].as_str(), Some("function" | "class")) {
                    index.name((at, "f", name), node);
                }
            }
        }
        index
    }

    fn name(&mut self, key: (usize, &'a str, &'a str), node: &'a Value) {
        let function = key.1 == "f";
        let known = self.names.entry(key);
        // A browser takes the first element of an id.
        known
            .and_modify(|known| *known = known.filter(|_| !function))
            .or_insert(Some(node));
    }

    /// The only file with this end of its path, first behind one of the folders.
    fn ending(&self, folders: &[&str], end: &str, not: usize) -> Option<usize> {
        let end = join("", end)?;
        let all = self.ends.get(end.rsplit('/').next()?)?;
        let fits = |tail: &str| {
            let fit = all.iter().filter(|at| {
                let rest = self.list[**at].0.strip_suffix(tail);
                **at != not && rest.is_some_and(|r| r.is_empty() || r.ends_with('/'))
            });
            fit.copied().collect::<Vec<_>>()
        };
        for folder in folders {
            match fits(&format!("{folder}/{end}"))[..] {
                [] => (),
                [one] => return Some(one),
                _ => return None,
            }
        }
        match fits(&end)[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The file that an address means in a file.
    fn target(&self, from: usize, facts: &Value, row: &Value) -> Option<usize> {
        let (how, address) = (row[0].as_str()?, row[1].as_str()?);
        if let Some(name) = address.strip_prefix("template:") {
            return self.ending(&["templates", "jinja2"], name, from);
        }
        if let Some(name) = address.strip_prefix("static:") {
            return self.ending(&["static", "assets"], &path(name)?, from);
        }
        let query = address.trim_start().starts_with('?');
        let address = path(address)?;
        let base = facts["base"].as_str().map(str::trim);
        let mut root = address.starts_with('/');
        match base {
            None | Some("" | "." | "./") => (),
            Some("/") => root = true,
            Some(_) => return None,
        }
        if query && !root {
            // Only a query: the page itself, which a part does not know.
            return (!self.around.contains_key(&from)).then_some(from);
        }
        let here = folder(self.list[from].0);
        let find = |base: &str| {
            let path = join(base, &address)?;
            if let Some(found) = self.at.get(&*path) {
                return Some(*found);
            }
            let index = |name: &str| self.at.get(&*join(&path, name)?).copied();
            let page = how == "page";
            let page = page.then(|| index("index.html").or_else(|| index("index.htm")));
            page.flatten()
        };
        if !root {
            return find(here);
        }
        // The root of a site is a folder around the page.
        let mut found = BTreeSet::new();
        let mut base = here;
        loop {
            found.extend(find(base));
            if base.is_empty() {
                break;
            }
            base = folder(base);
        }
        match found.len() {
            1 => found.first().copied(),
            0 => {
                let path = address.strip_prefix("/static/")?;
                self.ending(&["static"], path, from)
            }
            _ => None,
        }
    }

    /// The files that make a page: itself, what it extends, and with `parts` what it includes.
    fn family(&self, page: usize, parts: bool, out: &mut Set, depth: usize) {
        if depth > DEPTH || !out.insert(page) {
            return;
        }
        let Some(loads) = self.loads.get(&page) else {
            return;
        };
        for next in &loads.parents {
            self.family(*next, parts, out, depth + 1);
        }
        for next in loads.parts.iter().filter(|_| parts) {
            self.family(*next, parts, out, depth + 1);
        }
    }

    /// The files that make each page in which a template can stand.
    fn context(&self, page: usize) -> Set {
        let mut out = Set::new();
        let (mut seen, mut open) = (Set::new(), vec![page]);
        while let Some(page) = open.pop() {
            if seen.insert(page) {
                self.family(page, true, &mut out, 0);
                open.extend(self.around.get(&page).into_iter().flatten());
            }
        }
        out
    }

    /// The sheets of these files, with those that the sheets import.
    fn sheets(&self, pages: &Set) -> Set {
        let mut out = Set::new();
        let mut open: Vec<_> = pages.iter().copied().collect();
        while let Some(at) = open.pop() {
            if out.insert(at) {
                open.extend(self.loads.get(&at).into_iter().flat_map(|l| &l.sheets));
            }
        }
        out
    }

    /// The declaration of a name in each of these files, in the order of their paths.
    fn each(&self, files: &Set, sort: &'a str, name: &'a str) -> Vec<&'a Value> {
        let found = files
            .iter()
            .filter_map(|at| *self.names.get(&(*at, sort, name))?);
        found.collect()
    }

    /// The only declaration of a name in these files.
    fn one(&self, files: &Set, sort: &'a str, name: &'a str) -> Option<&'a Value> {
        let mut found = files
            .iter()
            .filter_map(|at| self.names.get(&(*at, sort, name)));
        let first = found.next()?;
        found.next().is_none().then_some(*first)?
    }
}

/// What can declare the names of a file.
#[derive(Default)]
struct Scope {
    pages: Set,
    sheets: Set,
    scripts: Set,
    modules: Set,
}

impl Index<'_> {
    fn scope(&self, pages: Set) -> Scope {
        let mut scope = Scope {
            sheets: self.sheets(&pages),
            ..Scope::default()
        };
        for page in &pages {
            for (script, own) in self.loads.get(page).into_iter().flat_map(|l| &l.scripts) {
                scope.modules.insert(*script);
                if *own {
                    scope.scripts.insert(*script);
                }
            }
        }
        scope.pages = pages;
        scope
    }
}

/// All links of pages and style sheets, and those of scripts into them.
pub fn edges(files: &Files) -> Vec<Link> {
    let page = |file: &Value| file["html"].is_object() || file["css"].is_object();
    if !files.values().any(page) {
        return Vec::new();
    }
    let index = Index::new(files);
    // The pages that load a sheet or a script, each as all files that make it.
    let mut users: FastMap<usize, Set> = FastMap::default();
    let mut scopes: FastMap<usize, Scope> = FastMap::default();
    for (at, (path, _)) in index.list.iter().enumerate() {
        if !files.get(path).is_some_and(|f| f["html"].is_object()) {
            continue;
        }
        let scope = index.scope(index.context(at));
        for used in scope.sheets.iter().chain(&scope.modules) {
            if !scope.pages.contains(used) {
                users.entry(*used).or_default().extend(&scope.pages);
            }
        }
        scopes.insert(at, scope);
    }
    let mut out = Vec::new();
    for (at, &(path, own_node)) in index.list.iter().enumerate() {
        let Some(file) = files.get(path) else {
            continue;
        };
        let Some(facts) = facts(file) else { continue };
        let html = file["html"].is_object();
        let mut seen = FastSet::default();
        let mut link =
            |source: &Value, target: &Value, kind: &str, line: &Value, column: &Value| {
                let id = |node: &Value| node["id"].as_str().map(str::to_owned);
                let key = (id(source), id(target), line.as_u64());
                if source["id"] != target["id"] && key.1.is_some() && seen.insert(key) {
                    out.push(Link::from(json!({
                        "source": source["id"], "target": target["id"], "kind": kind,
                        "line": line, "column": column,
                        "metadata": {"confidence": 0.9, "resolvedBy": "page"},
                    })));
                }
            };
        let owner = |row: &Value| {
            let node = row[2].as_u64().map(|i| &file["nodes"][i as usize]);
            node.filter(|n| n.is_object()).unwrap_or(own_node)
        };
        for row in rows(facts, "loads") {
            if let Some(found) = index.target(at, facts, row) {
                let kind = if row[0] == "page" {
                    "references"
                } else {
                    "imports"
                };
                link(owner(row), index.list[found].1, kind, &row[3], &row[4]);
            }
        }
        let made;
        let scope = match scopes.get(&at) {
            Some(scope) => scope,
            None => {
                let pages = users.remove(&at).unwrap_or_default();
                made = index.scope(pages);
                &made
            }
        };
        let own = Set::from([at]);
        let near;
        let sheets = if html || !file["css"].is_object() {
            &scope.sheets
        } else {
            // Without a page only the sheets that this one imports are known.
            near = &index.sheets(&own) | &scope.sheets;
            &near
        };
        for row in rows(facts, "uses") {
            let (Some(sort), Some(name)) = (row[0].as_str(), row[1].as_str()) else {
                continue;
            };
            let within = |files: &Set| index.one(files, sort, name);
            let found = match sort {
                "." | "#" | "-" | "k" => None,
                "@" if html => within(&own).or_else(|| within(&scope.pages)),
                "@" => within(&scope.pages),
                "e" => within(&scope.modules.union(&scope.pages).copied().collect()),
                "f" => match index.names.get(&(at, sort, name)) {
                    Some(own) => *own,
                    None => within(&scope.scripts.union(&scope.pages).copied().collect()),
                },
                _ => None,
            };
            let mut all: Vec<_> = found.into_iter().collect();
            if matches!(sort, "." | "#" | "-" | "k") {
                all = index.each(sheets, sort, name);
            }
            for found in all {
                let kind = match (row[5].as_str(), found["kind"] == "class") {
                    (Some("calls"), false) => "calls",
                    (Some("calls" | "instantiates"), true) => "instantiates",
                    (Some("extends"), true) => "extends",
                    _ => "references",
                };
                link(owner(row), found, kind, &row[3], &row[4]);
            }
        }
    }
    out
}
