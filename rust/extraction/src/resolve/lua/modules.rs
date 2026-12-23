// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The file that `require` means.
//!
//! Lua names a module by its path with dots, below a folder of `package.path`. Luau has
//! relative paths and the aliases of `.luaurc` or `.config.luau`. Roblox gives an instance
//! such as `script.Parent.A`, whose place comes from the folders and the project files of Rojo.

use super::super::list;
use super::{int, text};
use crate::files::{FastMap, FastSet, Files};
use crate::value::{json, Value};

const DEPTH: usize = 40;

/// A place in the tree of a Rojo project.
struct Place<'a> {
    parent: Option<usize>,
    children: FastMap<&'a str, usize>,
    /// The folder or file, without its extension.
    path: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Instance {
    /// A folder or module by its path without extension.
    Path(String),
    Place(usize),
}

pub(super) struct Modules<'a> {
    /// Files by their path without extension and `init`.
    paths: FastMap<String, &'a str>,
    /// Files by the last part of that path.
    names: FastMap<String, Vec<&'a str>>,
    folders: FastSet<String>,
    places: Vec<Place<'a>>,
    mounts: FastMap<String, Vec<usize>>,
    roots: Vec<usize>,
    /// Aliases of each folder, in lower case.
    aliases: FastMap<&'a str, Vec<(String, &'a str)>>,
}

fn folder(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

fn join(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn stem(path: &str) -> &str {
    let path = path
        .strip_suffix(".luau")
        .or_else(|| path.strip_suffix(".lua"))
        .unwrap_or(path);
    path.strip_suffix(".server")
        .or_else(|| path.strip_suffix(".client"))
        .unwrap_or(path)
}

/// The path of the module: the folder for its `init` file.
fn module(path: &str) -> &str {
    let stem = stem(path);
    match stem.rsplit_once('/') {
        Some((folder, "init")) => folder,
        _ if stem == "init" => "",
        _ => stem,
    }
}

fn is_init(path: &str) -> bool {
    stem(path).rsplit('/').next() == Some("init")
}

/// Keep what a Rojo project or `.luaurc` says.
pub(crate) fn annotate(file: &mut Value, path: &str, source: &str) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let project = name.ends_with(".project.json");
    if !project && name != ".luaurc" {
        return;
    }
    let source = source.trim_start_matches('\u{feff}');
    let Some(data) = super::super::modules::relaxed(source) else {
        return;
    };
    if project {
        if data["tree"].is_object() {
            file["rojo"] = data["tree"].clone();
        }
    } else if let Some(aliases) = data["aliases"].as_object() {
        let all = aliases.iter().map(|(name, path)| json!([name, path]));
        file["luaurc"] = all.collect::<Vec<_>>().into();
    }
}

impl<'a> Modules<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut modules = Self {
            paths: FastMap::default(),
            names: FastMap::default(),
            folders: FastSet::default(),
            places: Vec::new(),
            mounts: FastMap::default(),
            roots: Vec::new(),
            aliases: FastMap::default(),
        };
        let mut projects = Vec::new();
        for (path, file) in files.iter() {
            if file["rojo"].is_object() {
                projects.push((path, &file["rojo"]));
            }
            if file["luaurc"].is_array() {
                let all = list(&file["luaurc"]);
                let all = all.map(|a| (text(&a[0]).to_lowercase(), text(&a[1])));
                modules
                    .aliases
                    .entry(folder(path))
                    .or_default()
                    .extend(all);
            }
            let facts = &file["lua"];
            if !facts.is_object() {
                continue;
            }
            if path.ends_with(".config.luau") {
                modules.configured(folder(path), facts);
                continue;
            }
            let own = module(path);
            // `a.lua` goes before `a/init.lua`.
            let known = modules.paths.get(own);
            if known.is_none_or(|known| is_init(known) && !is_init(path)) {
                modules.paths.insert(own.to_owned(), path);
            }
            let name = own.rsplit('/').next().unwrap_or(own);
            let names = modules.names.entry(name.to_owned()).or_default();
            names.push(path);
            let mut at = folder(path);
            while !at.is_empty() && modules.folders.insert(at.to_owned()) {
                at = folder(at);
            }
        }
        let mut roots = FastMap::default();
        for (path, tree) in &projects {
            let root = modules.place(folder(path), tree, None);
            modules.roots.push(root);
            roots.insert(*path, root);
        }
        // A project can be a part of another one.
        for at in 0..modules.places.len() {
            let Some(path) = modules.places[at].path.clone() else {
                continue;
            };
            let default = format!("{path}/default.project.json");
            let own = [path.as_str(), default.trim_start_matches('/')];
            let Some(root) = own.iter().find_map(|p| roots.get(p)).copied() else {
                continue;
            };
            if root == at {
                continue;
            }
            let children = modules.places[root].children.clone();
            for (name, child) in children {
                modules.places[at].children.entry(name).or_insert(child);
            }
            if let Some(path) = modules.places[root].path.clone() {
                modules.mounts.entry(path.clone()).or_default().push(at);
                modules.places[at].path = Some(path);
            }
        }
        modules
    }

    /// Aliases in the table that `.config.luau` returns.
    fn configured(&mut self, folder: &'a str, facts: &'a Value) {
        let field = |row: &Value, name: &str| {
            let own = &facts["rows"][int(row) as usize];
            let table = (own[0] == "t").then(|| &facts["tables"][int(&own[1]) as usize])?;
            let found = list(&table[0]).find(|f| f[0] == name)?;
            Some(&facts["rows"][int(&found[1]) as usize])
        };
        let returned = &facts["functions"][0][3][0][0];
        let Some(luau) = field(returned, "luau").filter(|l| l[0] == "t") else {
            return;
        };
        let table = &facts["tables"][int(&luau[1]) as usize];
        let Some(aliases) = list(&table[0]).find(|f| f[0] == "aliases") else {
            return;
        };
        let own = &facts["rows"][int(&aliases[1]) as usize];
        let table = &facts["tables"][int(&own[1]) as usize];
        let all = list(&table[0]).filter_map(|f| {
            let path = &facts["rows"][int(&f[1]) as usize];
            (path[0] == "s").then(|| (text(&f[0]).to_lowercase(), text(&path[1])))
        });
        self.aliases.entry(folder).or_default().extend(all);
    }

    fn place(&mut self, folder: &str, tree: &'a Value, parent: Option<usize>) -> usize {
        let at = self.places.len();
        let path = match &tree["$path"] {
            Value::Object(path) => path.get("optional").and_then(Value::as_str),
            path => path.as_str(),
        };
        let path = path.and_then(|p| join(folder, p)).map(|p| {
            if p.ends_with(".project.json") {
                p
            } else {
                module(&p).to_owned()
            }
        });
        if let Some(path) = &path {
            self.mounts.entry(path.clone()).or_default().push(at);
        }
        self.places.push(Place {
            parent,
            children: FastMap::default(),
            path,
        });
        for (name, child) in tree.as_object().into_iter().flat_map(|t| t.iter()) {
            if !name.starts_with('$') && child.is_object() {
                let child = self.place(folder, child, Some(at));
                self.places[at].children.insert(name, child);
            }
        }
        at
    }

    /// The path of the file for the argument of `require`.
    pub fn required(&self, from: &str, rows: &'a Value, locals: &'a Value, row: u32) -> Option<&'a str> {
        let own = &rows[row as usize];
        if own[0] == "s" {
            return self.named(from, own[1].as_str()?);
        }
        let code = Code { rows, locals };
        let mut files = Vec::new();
        for instance in self.instances(from, &code, row, 0) {
            if let Some(file) = self.file(&instance) {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        match files[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    fn named(&self, from: &str, name: &str) -> Option<&'a str> {
        // An `init` file stands for its folder.
        let own = module(from);
        if name.starts_with("./") || name.starts_with("../") {
            let near = join(folder(own), name).and_then(|p| self.paths.get(&p));
            let old = || join(folder(from), name).and_then(|p| self.paths.get(&p));
            let found = near.or_else(old).copied();
            // Lua also knows a path with its extension.
            return found.or_else(|| self.paths.get(module(&join(folder(from), name)?)).copied());
        }
        if let Some(rest) = name.strip_prefix('@') {
            return self.aliased(own, from, rest, 0);
        }
        self.dotted(from, name)
    }

    fn aliased(&self, own: &str, from: &str, name: &str, depth: usize) -> Option<&'a str> {
        let (alias, rest) = name.split_once('/').unwrap_or((name, ""));
        if alias == "self" {
            return self.paths.get(&join(own, rest)?).copied();
        }
        if alias == "game" {
            let mut at = *self.roots.first()?;
            let mut parts = rest.split('/');
            let instance = parts.try_fold(Instance::Place(at), |at, name| self.child(&at, name));
            at = 0;
            let _ = at;
            return self.file(&instance?);
        }
        let alias = alias.to_lowercase();
        let mut at = folder(from);
        loop {
            let all = self.aliases.get(at).into_iter().flatten();
            if let Some((_, path)) = all.into_iter().find(|(name, _)| *name == alias) {
                if let Some(other) = path.strip_prefix('@').filter(|_| depth < 5) {
                    let dot = if rest.is_empty() { "" } else { "/" };
                    return self.aliased(own, from, &format!("{other}{dot}{rest}"), depth + 1);
                }
                let path = join(&join(at, path)?, rest)?;
                return self.paths.get(module(&path)).copied();
            }
            if at.is_empty() {
                return None;
            }
            at = folder(at);
        }
    }

    /// `a.b.c` below any folder. The nearest one to the file that asks is meant.
    fn dotted(&self, from: &str, name: &str) -> Option<&'a str> {
        let path = if name.contains('/') {
            stem(name).to_owned()
        } else {
            name.replace('.', "/")
        };
        let path = path.strip_suffix("/init").unwrap_or(&path);
        let last = path.rsplit('/').next()?;
        let shared = |file: &str| {
            let parts = folder(file).split('/').zip(folder(from).split('/'));
            parts.take_while(|(a, b)| a == b).count()
        };
        let mut best: Option<((usize, std::cmp::Reverse<usize>, bool), &'a str)> = None;
        let mut several = false;
        for file in self.names.get(last)? {
            let own = module(file);
            let Some(before) = own.strip_suffix(path) else {
                continue;
            };
            if !before.is_empty() && !before.ends_with('/') || *file == from {
                continue;
            }
            let near = if folder(before.trim_end_matches('/')).is_empty() {
                // Roots of modules, such as `src/`, are no nearer than others.
                shared(file)
            } else {
                shared(file)
            };
            let rank = (near, std::cmp::Reverse(before.len()), !is_init(file));
            match &best {
                Some((known, _)) if *known > rank => {}
                Some((known, _)) if *known == rank => several = true,
                _ => {
                    best = Some((rank, file));
                    several = false;
                }
            }
        }
        best.filter(|_| !several).map(|(_, file)| file)
    }

    // --- instances of Roblox ---

    fn file(&self, instance: &Instance) -> Option<&'a str> {
        match instance {
            Instance::Path(path) => self.paths.get(path).copied(),
            Instance::Place(at) => self.paths.get(self.places[*at].path.as_ref()?).copied(),
        }
    }

    fn parents(&self, instance: &Instance) -> Vec<Instance> {
        match instance {
            Instance::Path(path) => {
                let mounts = self.mounts.get(path).into_iter().flatten();
                let places = mounts.filter_map(|m| self.places[*m].parent);
                let mut found: Vec<_> = places.map(Instance::Place).collect();
                if found.is_empty() && !path.is_empty() {
                    found.push(Instance::Path(folder(path).to_owned()));
                }
                found
            }
            Instance::Place(at) => {
                let parent = self.places[*at].parent;
                parent.map(Instance::Place).into_iter().collect()
            }
        }
    }

    fn child(&self, instance: &Instance, name: &str) -> Option<Instance> {
        let path = match instance {
            Instance::Path(path) => path,
            Instance::Place(at) => {
                if let Some(child) = self.places[*at].children.get(name) {
                    return Some(Instance::Place(*child));
                }
                self.places[*at].path.as_ref()?
            }
        };
        let path = if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}/{name}")
        };
        (self.paths.contains_key(&path) || self.folders.contains(&path))
            .then_some(Instance::Path(path))
    }

    fn instances(&self, from: &str, code: &Code<'a>, row: u32, depth: usize) -> Vec<Instance> {
        if depth > DEPTH {
            return Vec::new();
        }
        let own = &code.rows[row as usize];
        let below = |row: &Value| self.instances(from, code, int(row), depth + 1);
        let children = |all: Vec<Instance>, name: &str| -> Vec<Instance> {
            let found = all.iter().filter_map(|i| self.child(i, name));
            found.collect()
        };
        match own[0].as_str().unwrap_or_default() {
            "g" if own[1] == "script" => vec![Instance::Path(module(from).to_owned())],
            "g" if own[1] == "game" => self.roots.iter().map(|r| Instance::Place(*r)).collect(),
            "g" if own[1] == "workspace" => {
                let roots = self.roots.iter().map(|r| Instance::Place(*r));
                children(roots.collect(), "Workspace")
            }
            "l" => {
                let local = &code.locals[int(&own[1]) as usize];
                match local[2].as_array().map_or(&[][..], Vec::as_slice) {
                    [init] => below(init),
                    _ => Vec::new(),
                }
            }
            "a" => below(&own[1]),
            "o" => {
                let mut all = list(&own[1]).map(below);
                all.find(|found| !found.is_empty()).unwrap_or_default()
            }
            "i" => {
                let base = below(&own[1]);
                let name = text(&own[2]);
                if name == "Parent" {
                    return base.iter().flat_map(|i| self.parents(i)).collect();
                }
                children(base, name)
            }
            "m" => {
                let argument = &code.rows[int(&own[3][0]) as usize];
                let Some(name) = argument[1].as_str().filter(|_| argument[0] == "s") else {
                    return Vec::new();
                };
                let base = below(&own[1]);
                match text(&own[2]) {
                    "WaitForChild" | "FindFirstChild" | "GetService" | "FindService" => {
                        children(base, name)
                    }
                    "FindFirstAncestor" => {
                        base.iter().flat_map(|i| self.ancestor(i, name)).collect()
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn ancestor(&self, instance: &Instance, name: &str) -> Vec<Instance> {
        let mut at = self.parents(instance);
        for _ in 0..DEPTH {
            let named = |i: &&Instance| match i {
                Instance::Path(path) => path.rsplit('/').next() == Some(name),
                Instance::Place(at) => {
                    let parent = self.places[*at].parent;
                    let own = parent.and_then(|p| self.places[p].children.get(name));
                    own == Some(at)
                }
            };
            let found: Vec<_> = at.iter().filter(named).cloned().collect();
            if !found.is_empty() || at.is_empty() {
                return found;
            }
            at = at.iter().flat_map(|i| self.parents(i)).collect();
        }
        Vec::new()
    }
}

struct Code<'a> {
    rows: &'a Value,
    locals: &'a Value,
}
