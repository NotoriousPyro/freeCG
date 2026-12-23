// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration of Haskell a name means.
//!
//! A name is one of the module or of an import, as the import and export lists say. A
//! module is searched in the source folders of the package, then in the packages that it
//! uses. Where two declarations fit there is no link. A method of a class leads to the
//! class, since the instance needs types.

use super::{list, Hit};
use crate::files::{FastMap, FastSet, Files};
use crate::value::Value;

/// Re-exports of re-exports beyond this are not followed.
const DEPTH: usize = 200;

/// Whether it is a type, and its name.
type Name<'a> = (bool, &'a str);

struct Decl<'a> {
    name: Name<'a>,
    module: usize,
    node: &'a Value,
    /// The type or class around it.
    parent: &'a str,
    /// A branch of the preprocessor that is not read declares it too.
    conditional: bool,
}

struct Import<'a> {
    module: Option<usize>,
    name: &'a str,
    /// The name in front of what it imports.
    alias: &'a str,
    qualified: bool,
    hiding: bool,
    list: Option<&'a [Value]>,
    conditional: bool,
}

struct Module<'a> {
    path: &'a str,
    name: &'a str,
    /// The folder where the name of the module starts.
    root: Option<&'a str>,
    node: &'a Value,
    own: FastMap<Name<'a>, Vec<usize>>,
    /// Members by the name of their type or class.
    members: FastMap<&'a str, Vec<usize>>,
    exports: Option<&'a [Value]>,
    imports: Vec<Import<'a>>,
}

struct Package<'a> {
    folder: &'a str,
    name: &'a str,
    /// Source folders of each part, and whether it is a library.
    folders: Vec<(bool, String, usize)>,
    uses: FastSet<&'a str>,
}

pub(super) struct Index<'a> {
    modules: Vec<Module<'a>>,
    names: FastMap<&'a str, Vec<usize>>,
    paths: FastMap<&'a str, usize>,
    packages: Vec<Package<'a>>,
    decls: Vec<Decl<'a>>,
    /// What each module gives to those that import it.
    given: Vec<Option<FastMap<Name<'a>, Vec<usize>>>>,
}

fn folder(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

fn under(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `src/` of `src/A/B.hs` for the module `A.B`.
fn root<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    let (stem, _) = path.rsplit_once('.')?;
    let rest = stem.strip_suffix(&name.replace('.', "/"))?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_suffix('/')
}

fn joined(folder: &str, more: &str) -> String {
    let mut parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    for part in more.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

fn array(value: &Value) -> Option<&[Value]> {
    value.as_array().map(|all| &all[..])
}

/// Whether an entry `T(..)` or `T(a, b)` names a member.
fn has(members: &Value, name: &str) -> bool {
    *members == true || list(members).any(|m| m == name)
}

fn add(found: &mut Vec<usize>, more: impl IntoIterator<Item = usize>) {
    for one in more {
        if !found.contains(&one) {
            found.push(one);
        }
    }
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            modules: Vec::new(),
            names: FastMap::default(),
            paths: FastMap::default(),
            packages: Vec::new(),
            decls: Vec::new(),
            given: Vec::new(),
        };
        for (path, file) in files.iter() {
            if file["cabal"].is_array() {
                index.package(path, &file["cabal"]);
            }
            if file["haskell"].is_object() {
                index.module(path, file);
            }
        }
        for module in 0..index.modules.len() {
            for import in 0..index.modules[module].imports.len() {
                let found = index.find(module, index.modules[module].imports[import].name);
                index.modules[module].imports[import].module = found;
            }
        }
        index.given.resize_with(index.modules.len(), || None);
        let mut open = vec![false; index.modules.len()];
        for module in 0..index.modules.len() {
            index.give(module, &mut open, 0);
        }
        index
    }

    fn package(&mut self, path: &'a str, facts: &'a Value) {
        let own = folder(path);
        let mut folders = Vec::new();
        for (at, part) in list(&facts[1]).enumerate() {
            let library = part[0] == true;
            let all = list(&part[1]).filter_map(Value::as_str);
            let before = folders.len();
            folders.extend(all.map(|f| (library, joined(own, f), at)));
            if folders.len() == before {
                folders.push((library, own.to_owned(), at));
            }
        }
        self.packages.push(Package {
            folder: own,
            name: facts[0].as_str().unwrap_or_default(),
            folders,
            uses: list(&facts[2]).filter_map(Value::as_str).collect(),
        });
    }

    fn module(&mut self, path: &'a str, file: &'a Value) {
        let facts = &file["haskell"];
        let node = |n: &Value| Some(&file["nodes"][n.as_u64()? as usize]);
        let (Some(name), Some(own)) = (facts["module"].as_str(), node(&facts["node"])) else {
            return;
        };
        let at = self.modules.len();
        let mut module = Module {
            path,
            name,
            root: root(path, name),
            node: own,
            own: FastMap::default(),
            members: FastMap::default(),
            exports: array(&facts["exports"]),
            imports: Vec::new(),
        };
        for d in list(&facts["decls"]) {
            let (Some(name), Some(node)) = (d[1].as_str(), node(&d[2])) else {
                continue;
            };
            let name = (d[0] == true, name);
            let parent = d[3].as_str().unwrap_or_default();
            module.own.entry(name).or_default().push(self.decls.len());
            if !parent.is_empty() {
                module
                    .members
                    .entry(parent)
                    .or_default()
                    .push(self.decls.len());
            }
            self.decls.push(Decl {
                name,
                module: at,
                node,
                parent,
                conditional: d[4] == true,
            });
        }
        for i in list(&facts["imports"]) {
            let Some(name) = i[0].as_str() else { continue };
            module.imports.push(Import {
                module: None,
                name,
                alias: i[2].as_str().unwrap_or(name),
                qualified: i[1] == true,
                hiding: i[3] == true,
                list: array(&i[4]),
                conditional: i[5] == true,
            });
        }
        self.names.entry(name).or_default().push(at);
        self.paths.insert(path, at);
        self.modules.push(module);
    }

    /// The module that `name` is in an import of another one.
    fn find(&self, from: usize, name: &str) -> Option<usize> {
        let all = self.names.get(name)?;
        let from = &self.modules[from];
        let only = |test: &dyn Fn(&Module) -> bool| {
            let mut fit = all.iter().filter(|m| test(&self.modules[**m]));
            let first = fit.next().copied();
            (first.is_some(), first.filter(|_| fit.next().is_none()))
        };
        let around = self.packages.iter().filter(|p| under(from.path, p.folder));
        let Some(own) = around.max_by_key(|p| p.folder.len()) else {
            if let (true, found) = only(&|m| m.root.is_some() && m.root == from.root) {
                return found;
            }
            return only(&|_| true).1;
        };
        let within = |folders: &[&(bool, String, usize)], m: &Module| {
            folders.iter().any(|(_, f, _)| m.root == Some(f))
        };
        // The folders of the parts that have this file.
        let has = own.folders.iter().filter(|(_, f, _)| match from.root {
            Some(root) if from.name != "Main" => root == f,
            _ => under(from.path, f),
        });
        let has: Vec<_> = has.map(|(_, _, part)| part).collect();
        let mine = own
            .folders
            .iter()
            .filter(|(_, _, part)| has.contains(&part));
        let mine: Vec<_> = mine.collect();
        let near = |m: &Module| {
            // A file beside a `main` that no part names.
            within(&mine, m) || mine.is_empty() && m.root.is_some() && m.root == from.root
        };
        if let (true, found) = only(&near) {
            return found;
        }
        let library: Vec<_> = own
            .folders
            .iter()
            .filter(|(library, ..)| *library)
            .collect();
        if let (true, found) = only(&|m| within(&library, m)) {
            return found;
        }
        let used = |p: &&Package| own.uses.contains(p.name) && p.folder != own.folder;
        let used: Vec<_> = self.packages.iter().filter(used).collect();
        let used = used
            .iter()
            .flat_map(|p| p.folders.iter().filter(|(library, ..)| *library));
        let used: Vec<_> = used.collect();
        only(&|m| within(&used, m)).1
    }

    /// Fill in what a module exports.
    fn give(&mut self, at: usize, open: &mut [bool], depth: usize) {
        if self.given[at].is_some() || open[at] {
            return;
        }
        open[at] = true;
        if self.modules[at].exports.is_some() && depth < DEPTH {
            for import in 0..self.modules[at].imports.len() {
                if let Some(other) = self.modules[at].imports[import].module {
                    self.give(other, open, depth + 1);
                }
            }
        }
        let given = self.exported(at);
        self.given[at] = Some(given);
        open[at] = false;
    }

    fn exported(&self, at: usize) -> FastMap<Name<'a>, Vec<usize>> {
        let module = &self.modules[at];
        let Some(exports) = module.exports else {
            return module.own.clone();
        };
        let mut out: FastMap<Name<'a>, Vec<usize>> = FastMap::default();
        let mut give = |name: Name<'a>, found: Vec<usize>| {
            if !found.is_empty() {
                add(out.entry(name).or_default(), found);
            }
        };
        for entry in exports {
            if entry[0] == "module" {
                let Some(name) = entry[1].as_str() else {
                    continue;
                };
                if name == module.name {
                    for (name, found) in &module.own {
                        give(*name, found.clone());
                    }
                }
                let all = module.imports.iter();
                for import in all.filter(|i| !i.qualified && i.alias == name) {
                    let given = import.module.and_then(|m| self.given[m].as_ref());
                    for (name, found) in given.into_iter().flatten() {
                        let found = found.iter().copied();
                        give(
                            *name,
                            found.filter(|d| self.lets(import, *name, *d)).collect(),
                        );
                    }
                }
                continue;
            }
            let Some(name) = entry[2].as_str() else {
                continue;
            };
            let name = (entry[0] == true, name);
            let qualifier = entry[1].as_str();
            let found = self.scope(at, qualifier, name);
            if !name.0 {
                give(name, found);
                continue;
            }
            let mut listed: Vec<&str> = list(&entry[3]).filter_map(Value::as_str).collect();
            if !entry[3].is_null() {
                // Data families have constructors in several modules.
                for decl in self.members(at, qualifier, &found, name.1) {
                    let own = &self.decls[decl];
                    if has(&entry[3], own.name.1) {
                        give(own.name, vec![decl]);
                        listed.retain(|l| *l != own.name.1);
                    }
                }
            }
            for name in listed {
                // A pattern synonym that goes with a type.
                give((false, name), self.scope(at, qualifier, (false, name)));
            }
            give(name, found);
        }
        out
    }

    /// Members of a type or class that a module can name.
    fn members(
        &self,
        at: usize,
        qualifier: Option<&str>,
        found: &[usize],
        name: &str,
    ) -> Vec<usize> {
        let mut out = Vec::new();
        let of = |module: &Module| module.members.get(name).cloned().unwrap_or_default();
        for decl in found {
            add(&mut out, of(&self.modules[self.decls[*decl].module]));
        }
        if found
            .iter()
            .any(|d| self.decls[*d].node["kind"] == "type_alias")
            || found.is_empty()
        {
            let own = &self.modules[at];
            add(&mut out, of(own));
            for import in &own.imports {
                let given = import.module.and_then(|m| self.given.get(m)?.as_ref());
                if qualifier.is_some_and(|q| q != import.alias) {
                    continue;
                }
                let all = given.into_iter().flatten().flat_map(|(_, found)| found);
                add(
                    &mut out,
                    all.copied().filter(|d| self.decls[*d].parent == name),
                );
            }
        }
        out
    }

    /// Whether the list of an import has a name.
    fn lets(&self, import: &Import<'a>, name: Name, decl: usize) -> bool {
        let Some(all) = import.list else { return true };
        let decl = &self.decls[decl];
        let named = all.iter().any(|entry| {
            let same = entry[2] == name.1;
            if entry[0] != true {
                return same && !name.0;
            }
            if same && (name.0 || import.hiding) {
                return true;
            }
            if entry[3].is_null() || !has(&entry[3], name.1) {
                return false;
            }
            entry[2] == decl.parent || entry[3] != true || self.bundled(import, entry, name.1)
        });
        named != import.hiding
    }

    /// Whether the module exports a pattern synonym with the type of an entry.
    fn bundled(&self, import: &Import<'a>, entry: &Value, name: &str) -> bool {
        let exports = import.module.and_then(|m| self.modules[m].exports);
        exports
            .into_iter()
            .flatten()
            .any(|e| e[0] == true && e[2] == entry[2] && list(&e[3]).any(|m| m == name))
    }

    /// What a name can be in a module.
    fn scope(&self, at: usize, qualifier: Option<&str>, name: Name) -> Vec<usize> {
        let module = &self.modules[at];
        if qualifier.is_none_or(|q| q == module.name) {
            if let Some(own) = module.own.get(&name) {
                return own.clone();
            }
        }
        let mut out = Vec::new();
        for import in &module.imports {
            let seen = match qualifier {
                Some(q) => q == import.alias,
                None => !import.qualified,
            };
            let given = import.module.filter(|_| seen);
            let given = given.and_then(|m| self.given.get(m)?.as_ref()?.get(&name));
            for decl in given.into_iter().flatten() {
                if self.lets(import, name, *decl) {
                    add(&mut out, [*decl]);
                    if import.conditional {
                        // Another branch can import something else.
                        add(&mut out, [usize::MAX]);
                    }
                }
            }
        }
        out
    }

    fn only(&self, found: &[usize]) -> Option<&Decl<'a>> {
        let [one] = *found else { return None };
        self.decls.get(one).filter(|d| !d.conditional)
    }

    /// A member of a type or class named as `M.T`.
    fn member(&self, at: usize, owner: &str, name: &str) -> Option<&Decl<'a>> {
        let (qualifier, owner) = split(owner);
        let found = self.scope(at, qualifier, (true, owner));
        let mut all = self.members(at, qualifier, &found, owner);
        all.retain(|d| self.decls[*d].name.1 == name);
        self.only(&all)
    }

    /// A field of the type of a constructor.
    fn field(&self, at: usize, constructor: &str, name: &str) -> Option<&Decl<'a>> {
        let (qualifier, constructor) = split(constructor);
        let own = self.only(&self.scope(at, qualifier, (false, constructor)))?;
        // A pattern synonym has fields of its own.
        let parent = if own.parent.is_empty() {
            constructor
        } else {
            own.parent
        };
        let all = self.modules[own.module].members.get(parent)?;
        let fields = all.iter().copied().filter(|d| {
            let decl = &self.decls[*d];
            decl.name.1 == name && decl.node["kind"] == "field"
        });
        self.only(&fields.collect::<Vec<_>>())
    }

    pub fn resolve(&self, path: &str, file: &'a Value, site: &Value) -> Option<Hit<'a>> {
        let at = *self.paths.get(path)?;
        let name = site["referenceName"].as_str()?;
        let module = site["module"].as_str();
        let from = || {
            self.modules[at]
                .imports
                .iter()
                .find(|i| site["from"] == i.name)?
                .module
        };
        let hit = |decl: &Decl<'a>| {
            if decl.module == at {
                Hit::qualified(decl.node)
            } else {
                Hit::imported(decl.node)
            }
        };
        let scope = |is_type: bool| self.scope(at, module, (is_type, name));
        match site["want"].as_str()? {
            "module" => {
                let mut found = Vec::new();
                if site["space"] == "alias" {
                    let own = &self.modules[at];
                    if module == Some(own.name) {
                        return Some(Hit::qualified(own.node));
                    }
                    let all = own.imports.iter().filter(|i| Some(i.alias) == module);
                    found.extend(all.map(|i| i.module));
                    found.dedup();
                }
                let one = match found[..] {
                    [] => self.find(at, module?)?,
                    [one] => one?,
                    _ => return None,
                };
                Some(Hit::imported(self.modules[one].node))
            }
            want @ ("value" | "type") if site["from"].is_string() => {
                let given = self.given[from()?].as_ref()?;
                let found = given.get(&(want == "type", name))?;
                self.only(found).map(hit)
            }
            "member" => {
                let class = site["class"].as_str()?;
                if site["from"].is_string() {
                    let from = from()?;
                    let given = self.given[from].as_ref()?;
                    let found = [false, true].map(|t| given.get(&(t, name)));
                    let found: Vec<_> = found.into_iter().flatten().flatten().copied().collect();
                    let mut own = found.clone();
                    own.retain(|d| self.decls[*d].parent == class);
                    return self
                        .only(if own.is_empty() { &found } else { &own })
                        .map(hit);
                }
                let own = self.member(at, class, name);
                own.or_else(|| self.only(&self.scope(at, None, (false, name))))
                    .map(hit)
            }
            "method" => self.member(at, site["class"].as_str()?, name).map(hit),
            "type" => self.only(&scope(true)).map(hit),
            want => {
                let fields = array(&site["fields"]).unwrap_or_default();
                let mut all = fields.iter().filter_map(Value::as_str);
                if let Some(found) = all.find_map(|c| self.field(at, c, name)) {
                    return Some(hit(found));
                }
                if let Some(own) = site["own"].as_u64() {
                    return Some(Hit::qualified(&file["nodes"][own as usize]));
                }
                if site["bound"] == true || want == "field" && !fields.is_empty() {
                    return None;
                }
                self.only(&scope(false)).map(hit)
            }
        }
    }
}

/// `M.C` as its module and name. The name can be an operator with dots.
fn split(name: &str) -> (Option<&str>, &str) {
    let mut end = 0;
    for part in name.split('.') {
        let word = part.starts_with(char::is_uppercase)
            && part
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '\'');
        let next = end + part.len() + 1;
        if !word || next >= name.len() {
            break;
        }
        end = next;
    }
    match end {
        0 => (None, name),
        _ => (Some(&name[..end - 1]), &name[end..]),
    }
}

#[cfg(test)]
mod tests;
