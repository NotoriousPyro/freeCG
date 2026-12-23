// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration of Elixir a name means.
//!
//! A module is found by its full name, a function by its name and arity. A name without a
//! module is one of the module around it or of an import that it sees. `use` adds the
//! imports and aliases that the used module quotes. Where two declarations fit there is no
//! link, and a function that no source declares leads to its module.

use super::{list, Hit};
use crate::files::{FastMap, FastSet, Files};
use crate::value::Value;

/// A `use` in the quoted code of a `use`.
const DEPTH: usize = 5;

struct Function<'a> {
    least: u64,
    most: u64,
    node: &'a Value,
    what: &'a str,
    private: bool,
}

struct Module<'a> {
    path: &'a str,
    node: &'a Value,
    structure: Option<&'a Value>,
    behaviours: &'a Value,
    env: u64,
    functions: FastMap<&'a str, Vec<Function<'a>>>,
    /// What each function quotes.
    quotes: FastMap<&'a str, Vec<&'a Value>>,
}

pub(super) struct Index<'a> {
    files: &'a Files,
    modules: Vec<Module<'a>>,
    names: FastMap<&'a str, Vec<usize>>,
    /// The first module of each file.
    first: FastMap<&'a str, usize>,
    /// Folders with a `mix.exs`.
    projects: FastSet<&'a str>,
}

fn folder(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

fn allowed(filter: &Value, name: &str, arity: u64, what: &str) -> bool {
    let named = || {
        let mut all = list(&filter[1]).filter_map(Value::as_str);
        all.any(|f| {
            f.rsplit_once('/')
                .is_some_and(|(n, a)| n == name && a.parse() == Ok(arity))
        })
    };
    match filter[0].as_str() {
        Some("only") => named(),
        Some("except") => !named(),
        Some("what") => filter[1] == what,
        _ => true,
    }
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            files,
            modules: Vec::new(),
            names: FastMap::default(),
            first: FastMap::default(),
            projects: FastSet::default(),
        };
        for (path, file) in files.iter() {
            let facts = &file["elixir"];
            if !facts.is_object() {
                continue;
            }
            if path == "mix.exs" || path.ends_with("/mix.exs") {
                index.projects.insert(folder(path));
            }
            let node = |n: &Value| Some(&file["nodes"][n.as_u64()? as usize]);
            let first = index.modules.len();
            index.first.insert(path, first);
            for module in list(&facts["modules"]) {
                let (Some(name), Some(own)) = (module[0].as_str(), node(&module[1])) else {
                    continue;
                };
                index
                    .names
                    .entry(name)
                    .or_default()
                    .push(index.modules.len());
                index.modules.push(Module {
                    path,
                    node: own,
                    structure: node(&module[2]),
                    env: module[3].as_u64().unwrap_or_default(),
                    behaviours: &module[4],
                    functions: FastMap::default(),
                    quotes: FastMap::default(),
                });
            }
            let at = |n: &Value| n.as_u64().map(|n| first + n as usize);
            for f in list(&facts["functions"]) {
                let (Some(module), Some(name), Some(node)) =
                    (at(&f[0]), f[1].as_str(), node(&f[4]))
                else {
                    continue;
                };
                let own = index.modules[module].node;
                // `defimpl` for several types declares several modules with one body.
                for module in &mut index.modules[module..] {
                    if !std::ptr::eq(module.node, own) {
                        break;
                    }
                    module.functions.entry(name).or_default().push(Function {
                        least: f[2].as_u64().unwrap_or_default(),
                        most: f[3].as_u64().unwrap_or_default(),
                        node,
                        what: f[5].as_str().unwrap_or_default(),
                        private: f[6] == true,
                    });
                }
            }
            for quote in list(&facts["quotes"]) {
                if let (Some(module), Some(name)) = (at(&quote[0]), quote[1].as_str()) {
                    let quotes = &mut index.modules[module].quotes;
                    quotes.entry(name).or_default().push(&quote[2]);
                }
            }
        }
        index
    }

    fn project(&self, path: &str) -> Option<&str> {
        let mut at = folder(path);
        loop {
            if let Some(found) = self.projects.get(at) {
                return Some(found);
            }
            if at.is_empty() {
                return None;
            }
            at = folder(at);
        }
    }

    fn module(&self, path: &str, name: &str) -> Option<&Module<'a>> {
        let all = self.names.get(name)?;
        let only = |test: &dyn Fn(&Module) -> bool| {
            let mut found = all.iter().map(|m| &self.modules[*m]).filter(|m| test(m));
            let first = found.next();
            (first.is_some(), first.filter(|_| found.next().is_none()))
        };
        if let [one] = all[..] {
            return Some(&self.modules[one]);
        }
        if let (true, found) = only(&|m| m.path == path) {
            return found;
        }
        let own = self.project(path)?;
        only(&|m| self.project(m.path) == Some(own)).1
    }

    /// Entries of the chain that a place sees, the latest first.
    fn seen(&self, path: &str, env: u64) -> impl Iterator<Item = &'a Value> {
        let envs = self.files.get(path).map(|file| &file["elixir"]["envs"]);
        let mut next = env;
        std::iter::from_fn(move || {
            let entry = &envs?[(next as usize).checked_sub(1)?];
            next = entry[0].as_u64()?;
            Some(&entry[1])
        })
    }

    /// Visit what `use` adds: the quoted entries of the used module, the latest first.
    fn quoted<T>(
        &self,
        path: &str,
        used: &Value,
        depth: usize,
        visit: &mut dyn FnMut(&str, &'a Value) -> Option<T>,
    ) -> Option<T> {
        let module = self.module(path, used[1].as_str()?)?;
        let own = module.quotes.get("__using__")?;
        let which = used[3]
            .as_str()
            .filter(|_| own.iter().any(|q| q[0] == "dispatch"));
        self.inside(module, which.unwrap_or("__using__"), depth, visit)
    }

    fn inside<T>(
        &self,
        module: &Module<'a>,
        function: &str,
        depth: usize,
        visit: &mut dyn FnMut(&str, &'a Value) -> Option<T>,
    ) -> Option<T> {
        let depth = depth.checked_sub(1)?;
        for entry in module.quotes.get(function)?.iter().rev() {
            let found = match entry[0].as_str() {
                Some("include") => self.inside(module, entry[1].as_str()?, depth, visit),
                Some("use") => self.quoted(module.path, entry, depth, visit),
                _ => visit(module.path, entry),
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Visit all that a place sees, also through `use`.
    fn visit<T>(
        &self,
        path: &str,
        env: u64,
        visit: &mut dyn FnMut(&str, &'a Value) -> Option<T>,
    ) -> Option<T> {
        self.seen(path, env)
            .find_map(|entry| match entry[0].as_str() {
                Some("use") => self.quoted(path, entry, DEPTH, visit),
                _ => visit(path, entry),
            })
    }

    /// The module of a site, with an alias that a `use` can have added.
    fn meant(&self, path: &str, name: &str, raw: bool, env: u64) -> Option<&Module<'a>> {
        if raw && env > 0 {
            let (first, rest) = name.split_once('.').unwrap_or((name, ""));
            let alias = self.visit(path, env, &mut |from, entry| {
                let own = entry[0] == "alias" && entry[1] == first;
                own.then(|| Some((from.to_owned(), entry[2].as_str()?)))
            });
            if let Some((from, full)) = alias.flatten() {
                let dot = if rest.is_empty() { "" } else { "." };
                return self.module(&from, &format!("{full}{dot}{rest}"));
            }
        }
        self.module(path, name)
    }

    fn function(
        &self,
        module: &Module<'a>,
        name: &str,
        arity: u64,
        private: bool,
        what: impl Fn(&str) -> bool,
    ) -> Option<&'a Value> {
        let all = module.functions.get(name)?.iter();
        let mut fit = all.filter(|f| {
            (f.least..=f.most).contains(&arity) && what(f.what) && (private || !f.private)
        });
        let first = fit.next()?;
        fit.next().is_none().then_some(first.node)
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        let env = site["env"].as_u64().unwrap_or_default();
        let arity = site["arity"].as_u64();
        let code = |what: &str| matches!(what, "function" | "macro");
        let within = || {
            let at = (site["within"].as_u64()? as usize).checked_sub(1)?;
            self.modules.get(self.first.get(path)? + at)
        };
        let module = || self.meant(path, site["module"].as_str()?, site["raw"] == true, env);
        let node = match site["want"].as_str()? {
            "module" => module()?.node,
            "struct" => {
                let module = module()?;
                module.structure.unwrap_or(module.node)
            }
            "remote" => {
                let module = module()?;
                let found = arity.and_then(|n| self.function(module, name, n, false, code));
                found.unwrap_or(module.node)
            }
            "only" => self.function(module()?, name, arity?, true, code)?,
            "type" if site["module"].is_string() => {
                let module = module()?;
                let found = self.function(module, name, arity?, false, |w| w == "type");
                found.unwrap_or(module.node)
            }
            "type" => self.function(within()?, name, arity?, true, |w| w == "type")?,
            "callback" => self.callback(path, site, name, arity?, within()?)?,
            _ => {
                let arity = arity?;
                let own = within();
                if let Some(own) = own.filter(|own| {
                    let mut all = own.functions.get(name).into_iter().flatten();
                    all.any(|f| (f.least..=f.most).contains(&arity) && code(f.what))
                }) {
                    return Some(Hit::qualified(self.function(own, name, arity, true, code)?));
                }
                let mut seen = FastSet::default();
                let found = self.visit(path, env, &mut |from, entry| {
                    if entry[0] != "import" {
                        return None;
                    }
                    let module = self.module(from, entry[1].as_str()?)?;
                    // A later import of a module takes the place of an earlier one.
                    if !seen.insert(std::ptr::from_ref(module).addr()) {
                        return None;
                    }
                    self.function(module, name, arity, false, |w| {
                        code(w) && allowed(&entry[3], name, arity, w)
                    })
                });
                return found.map(Hit::imported);
            }
        };
        Some(Hit::qualified(node))
    }

    /// The callback of a behaviour or protocol that a function implements.
    fn callback(
        &self,
        path: &str,
        site: &Value,
        name: &str,
        arity: u64,
        own: &Module<'a>,
    ) -> Option<&'a Value> {
        let env = own.env;
        let of = |module: &Module<'a>| {
            let find = |what: &str| self.function(module, name, arity, false, |w| w == what);
            find("callback").or_else(|| {
                let protocol = module.node["kind"] == "protocol";
                protocol.then(|| find("function")).flatten()
            })
        };
        if let Some(module) = site["module"].as_str() {
            return of(self.meant(path, module, site["raw"] == true, env)?);
        }
        let mut found: Vec<&'a Value> = Vec::new();
        for other in list(own.behaviours) {
            let module = other[0].as_str();
            let module = module.and_then(|m| self.meant(path, m, other[1] == true, env));
            found.extend(module.and_then(of));
        }
        self.visit(path, env, &mut |from, entry| {
            if entry[0] == "behaviour" {
                found.extend(self.module(from, entry[1].as_str()?).and_then(of));
            }
            None::<()>
        });
        found.dedup_by(|a, b| std::ptr::eq(*a, *b));
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
