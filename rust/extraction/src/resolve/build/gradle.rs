// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the names of build scripts of Gradle mean.
//!
//! A build is a folder with settings, or `buildSrc`. A script of a convention plugin stands in
//! one build and is about the projects of the build that uses it.

use super::{node, rows, Out};
use crate::files::{FastMap, FastSet, Files};
use crate::sheet::{folder, join};
use crate::value::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Scripts that apply each other end here.
const STEPS: usize = 64;

#[derive(Default)]
struct Build<'a> {
    /// The settings and the nodes of the projects by path.
    settings: Option<&'a str>,
    modules: BTreeMap<String, &'a Value>,
    /// Folders of projects, and the path of the project in one.
    folders: FastMap<String, String>,
    /// Projects by the names of accessors.
    typed: FastMap<String, Option<String>>,
    catalogs: BTreeMap<String, &'a str>,
    /// Builds that include this one, or whose `buildSrc` it is.
    users: BTreeSet<String>,
}

struct Script<'a> {
    file: &'a Value,
    facts: &'a Value,
    own: &'a Value,
    build: String,
    /// The path of its project, or `None` for a script that others apply.
    project: Option<String>,
}

type Alias<'a> = FastMap<(&'a str, &'a str), &'a Value>;

struct Index<'a> {
    files: &'a Files,
    builds: BTreeMap<String, Build<'a>>,
    scripts: BTreeMap<&'a str, Script<'a>>,
    aliases: FastMap<&'a str, Alias<'a>>,
    /// Scripts and classes of plugins by ID.
    plugins: FastMap<&'a str, Vec<(&'a str, &'a Value)>>,
    /// Tasks by script and name.
    tasks: FastMap<(&'a str, &'a str), Vec<(&'a str, &'a Value)>>,
    /// Scripts that a script applies, and that apply it.
    applied: FastMap<&'a str, BTreeSet<&'a str>>,
    users: FastMap<&'a str, BTreeSet<&'a str>>,
}

fn is_script(path: &str) -> bool {
    path.ends_with(".gradle") || path.ends_with(".gradle.kts")
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.strip_suffix(".kts").unwrap_or(name);
    name.strip_suffix(".gradle").unwrap_or(name)
}

/// The name of an accessor: `a-b_c.d` is `aBCD`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.' | ' ') {
            upper = true;
        } else if std::mem::take(&mut upper) {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn file_node(file: &Value) -> Option<&Value> {
    rows(file, "nodes").find(|n| n["kind"] == "file")
}

/// The folder and all around it.
fn folders(path: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(folder(path));
    std::iter::from_fn(move || {
        let own = next?;
        next = (!own.is_empty()).then(|| folder(own));
        Some(own)
    })
}

impl<'a> Index<'a> {
    fn new(files: &'a Files) -> Option<Self> {
        let mut index = Self {
            files,
            builds: BTreeMap::new(),
            scripts: BTreeMap::new(),
            aliases: FastMap::default(),
            plugins: FastMap::default(),
            tasks: FastMap::default(),
            applied: FastMap::default(),
            users: FastMap::default(),
        };
        if !files.values().any(|file| file["gradle"].is_object()) {
            return None;
        }
        for (path, file) in files.iter().filter(|(path, _)| is_script(path)) {
            if stem(path) == "settings" {
                let build = index.builds.entry(folder(path).to_owned()).or_default();
                build.settings = Some(path);
            }
            if let Some(end) = format!("/{path}").rfind("/buildSrc/") {
                index.builds.entry(path[..end + 8].to_owned()).or_default();
            }
            if folders(path).all(|f| !index.builds.contains_key(f)) && !path.contains('/') {
                index.builds.entry(String::new()).or_default();
            }
            let _ = file;
        }
        index.read_settings();
        for (path, file) in files.iter().filter(|(path, _)| is_script(path)) {
            let Some(own) = file_node(file) else { continue };
            let build = folders(path).find(|f| index.builds.contains_key(*f));
            let build = build.unwrap_or_default().to_owned();
            let home = index.builds.get(&build);
            let project = home.and_then(|b| b.folders.get(folder(path)).cloned());
            // Other scripts next to the one of a project are not about it alone.
            let is_build = project
                .as_ref()
                .is_some_and(|project| index.build_file(&build, project) == Some(path));
            let facts = &file["gradle"];
            index.scripts.insert(
                path,
                Script {
                    file,
                    facts,
                    own,
                    build,
                    project: project.filter(|_| is_build),
                },
            );
            for row in rows(facts, "tasks") {
                if let (Some(name), Some(node), Some(scope)) =
                    (row[0].as_str(), node(file, &row[1]), row[2].as_str())
                {
                    index
                        .tasks
                        .entry((path, name))
                        .or_default()
                        .push((scope, node));
                }
            }
        }
        for (path, file) in files.iter() {
            let facts = &file["gradle"];
            for row in rows(facts, "aliases") {
                if let (Some(sort), Some(alias), Some(node)) =
                    (row[0].as_str(), row[1].as_str(), node(file, &row[2]))
                {
                    index
                        .aliases
                        .entry(path)
                        .or_default()
                        .insert((sort, alias), node);
                }
            }
        }
        index.read_plugins();
        index.read_applied();
        Some(index)
    }

    fn read_settings(&mut self) {
        let roots: Vec<_> = self.builds.keys().cloned().collect();
        for root in &roots {
            let Some(settings) = self.builds[root].settings else {
                self.default_catalog(root);
                let build = self.builds.get_mut(root);
                if let Some(build) = build {
                    build.folders.insert(root.clone(), ":".into());
                }
                continue;
            };
            let Some(file) = self.files.get(settings) else {
                continue;
            };
            let facts = &file["gradle"];
            let mut build = std::mem::take(self.builds.entry(root.clone()).or_default());
            let mut places: FastMap<&str, String> = FastMap::default();
            let mut top = String::new();
            for row in rows(facts, "modules") {
                let (Some(path), Some(written), Some(node)) =
                    (row[0].as_str(), row[1].as_str(), node(file, &row[4]))
                else {
                    continue;
                };
                // The folder of a project is in the one of its parent.
                let (parent, name) = written.rsplit_once(':').unwrap_or_default();
                let place = match row[2].as_str() {
                    Some(folder) => join(root, folder),
                    None if written == ":" => Some(root.clone()),
                    None => {
                        let parent = if parent.is_empty() { ":" } else { parent };
                        places.get(parent).and_then(|parent| join(parent, name))
                    }
                };
                if let Some(place) = place.filter(|p| !p.contains('?')) {
                    places.insert(written, place.clone());
                    build.folders.insert(place, path.to_owned());
                }
                let names: Vec<_> = path
                    .split(':')
                    .filter(|n| !n.is_empty())
                    .map(camel)
                    .collect();
                let name = names.join(".");
                if written == ":" {
                    top = camel(node["name"].as_str().unwrap_or_default());
                    build.typed.insert(top.clone(), Some(path.to_owned()));
                } else {
                    for name in [format!("{top}.{name}"), name] {
                        let known = build.typed.entry(name);
                        known
                            .and_modify(|p| *p = None)
                            .or_insert(Some(path.to_owned()));
                    }
                }
                build.modules.insert(path.to_owned(), node);
            }
            for row in rows(facts, "tomls") {
                if let (Some(name), Some(path)) = (row[0].as_str(), row[1].as_str()) {
                    let path = join(root, path).and_then(|p| self.files.get_key_value(&p));
                    if let Some((path, _)) = path {
                        build.catalogs.insert(name.to_owned(), path);
                    }
                }
            }
            self.builds.insert(root.clone(), build);
            self.default_catalog(root);
            for row in rows(facts, "builds") {
                let inner = row[0].as_str().and_then(|path| join(root, path));
                if let Some(inner) = inner.filter(|i| i != root) {
                    if let Some(inner) = self.builds.get_mut(&inner) {
                        inner.users.insert(root.clone());
                    }
                }
            }
        }
        for root in roots
            .iter()
            .filter(|r| r.rsplit('/').next() == Some("buildSrc"))
        {
            let user = folders(root).find(|f| roots.iter().any(|r| r == f));
            if let (Some(user), Some(build)) = (user.map(str::to_owned), self.builds.get_mut(root))
            {
                build.users.insert(user);
            }
        }
    }

    fn default_catalog(&mut self, root: &str) {
        let path = join(root, "gradle/libs.versions.toml");
        let path = path.and_then(|p| self.files.get_key_value(&p));
        if let (Some((path, _)), Some(build)) = (path, self.builds.get_mut(root)) {
            build.catalogs.entry("libs".into()).or_insert(path);
        }
    }

    /// The script of a project: the usual one, or one with the name of the project.
    fn build_file(&self, build: &str, project: &str) -> Option<&'a str> {
        let home = self.builds.get(build)?;
        let place = home.folders.iter().find(|(_, path)| *path == project)?.0;
        let last = project.rsplit(':').next().unwrap_or_default();
        let set = home
            .settings
            .and_then(|s| self.files.get(s))
            .and_then(|file| {
                let mut all = rows(&file["gradle"], "modules");
                all.find(|m| m[0] == project)?[3].as_str()
            });
        let own = [format!("{last}.gradle"), format!("{last}.gradle.kts")];
        let usual = ["build.gradle".to_owned(), "build.gradle.kts".to_owned()];
        let names = set.map(str::to_owned).into_iter().chain(usual);
        let mut names = names.chain(own.into_iter().filter(|_| !last.is_empty()));
        names.find_map(|name| {
            let path = join(place, &name)?;
            Some(self.files.get_key_value(&path)?.0)
        })
    }

    fn read_plugins(&mut self) {
        let mut classes: FastMap<&str, Vec<(&str, &Value)>> = FastMap::default();
        for (path, file) in self.files.iter() {
            if let Some(script) = self.scripts.get(path) {
                let inner = path.contains("src/") && !matches!(stem(path), "build" | "settings");
                if inner {
                    let id = stem(path);
                    // One for settings ends with `.settings`.
                    let id = id.strip_suffix(".settings").unwrap_or(id);
                    let package = script.facts["package"][0].as_str();
                    match package {
                        // An ID with a package has no text in the file. Look it up by its end.
                        Some(package) => self.packaged(id, package, path, script.own),
                        None => {
                            self.plugins.entry(id).or_default().push((path, script.own));
                        }
                    }
                }
            }
            for row in rows(&file["gradle"], "classes") {
                if let (Some(id), Some(class)) = (row[0].as_str(), row[1].as_str()) {
                    classes.entry(class).or_default().push((id, file));
                }
            }
        }
        if classes.is_empty() {
            return;
        }
        // A class by its file, as Java and Kotlin name them.
        let mut ends: FastMap<&str, Vec<&str>> = FastMap::default();
        for class in classes.keys() {
            let name = class.rsplit('.').next().unwrap_or(class);
            ends.entry(name).or_default().push(class);
        }
        for (path, file) in self.files.iter() {
            let name = path.rsplit('/').next().unwrap_or(path);
            let Some((name, "java" | "kt" | "groovy")) = name.rsplit_once('.') else {
                continue;
            };
            for class in ends.get(name).into_iter().flatten() {
                let end = format!("/{}.", class.replace('.', "/"));
                let whole = format!("/{path}");
                // Kotlin can leave out the folders of the package.
                let package = class.rsplit_once('.').map_or("", |(package, _)| package);
                let stated = || {
                    rows(file, "nodes").any(|n| {
                        n["kind"] == "namespace" && n["name"] == package
                            || n["qualifiedName"]
                                .as_str()
                                .is_some_and(|q| q.replace("::", ".") == **class)
                    })
                };
                if !whole.contains(&end) && !stated() {
                    continue;
                }
                let node = rows(file, "nodes")
                    .find(|n| n["name"] == name && matches!(n["kind"].as_str(), Some("class")));
                for (id, _) in classes.get(class).into_iter().flatten() {
                    if let Some(node) = node {
                        let all = self.plugins.entry(id).or_default();
                        if !all.iter().any(|(p, _)| *p == path) {
                            all.push((path, node));
                        }
                    }
                }
            }
        }
    }

    /// A plugin whose script has a package. The IDs that scripts name are the keys.
    fn packaged(&mut self, id: &'a str, package: &'a str, path: &'a str, own: &'a Value) {
        let whole = format!("{package}.{id}");
        let scripts = self.scripts.values();
        let named = scripts
            .flat_map(|s| rows(s.facts, "plugins"))
            .filter_map(|r| r[0].as_str());
        let named: FastSet<_> = named.filter(|n| *n == whole).collect();
        for id in named {
            self.plugins.entry(id).or_default().push((path, own));
        }
    }

    fn read_applied(&mut self) {
        let mut pairs = Vec::new();
        for (path, script) in &self.scripts {
            for row in rows(script.facts, "scripts") {
                pairs.extend(self.script(path, row).map(|to| (*path, to)));
            }
            for row in rows(script.facts, "plugins") {
                let found = row[0].as_str().and_then(|id| self.plugin(path, id));
                pairs.extend(found.map(|(to, _)| (*path, to)));
            }
        }
        for (from, to) in pairs {
            self.applied.entry(from).or_default().insert(to);
            self.users.entry(to).or_default().insert(from);
        }
    }

    /// The builds that a script can be about, the most likely first.
    fn homes(&self, path: &str) -> Vec<&Build<'a>> {
        let Some(script) = self.scripts.get(path) else {
            return Vec::new();
        };
        let Some(own) = self.builds.get(&script.build) else {
            return Vec::new();
        };
        let users = || own.users.iter().filter_map(|u| self.builds.get(u));
        if path.contains("src/main/") {
            let mut all: Vec<_> = users().collect();
            // One build that another one includes for its plugins, which is in a third one.
            for user in own.users.iter().filter_map(|u| self.builds.get(u)) {
                all.extend(user.users.iter().filter_map(|u| self.builds.get(u)));
            }
            all.push(own);
            return all;
        }
        vec![own]
    }

    /// The project that a script or a block of it is about.
    fn current(&self, path: &str, scope: &str) -> Option<String> {
        if scope.starts_with(':') {
            return Some(scope.to_owned());
        }
        self.scripts.get(path)?.project.clone()
    }

    fn project(&self, path: &str, row: &Value) -> Option<&'a Value> {
        let (sort, name, scope) = (row[1].as_str()?, row[2].as_str()?, row[4].as_str()?);
        let current = self.current(path, scope).unwrap_or_else(|| ":".into());
        for home in self.homes(path) {
            let found = if sort == "typed" {
                let mut name = name;
                loop {
                    if let Some(found) = home.typed.get(name) {
                        break found.clone();
                    }
                    match name.rsplit_once('.') {
                        Some((rest, _)) => name = rest,
                        None => break None,
                    }
                }
            } else if name.starts_with(':') {
                Some(name.to_owned())
            } else {
                Some(format!("{}:{name}", current.trim_end_matches(':')))
            };
            if let Some(node) = found.and_then(|path| home.modules.get(&path)) {
                return Some(node);
            }
        }
        None
    }

    /// A script that `apply from` names.
    fn script(&self, path: &str, row: &Value) -> Option<&'a str> {
        let (name, root) = (row[0].as_str()?, row[1] == true);
        let script = self.scripts.get(path)?;
        let own = [folder(path), &*script.build];
        let bases = if root { &own[1..] } else { &own[..] };
        bases.iter().find_map(|base| {
            let path = join(base, name)?;
            Some(*self.scripts.get_key_value(&*path)?.0)
        })
    }

    fn plugin(&self, path: &str, id: &str) -> Option<(&'a str, &'a Value)> {
        let all = self.plugins.get(id)?;
        if let [one] = all[..] {
            return Some(one);
        }
        // The one in the build itself, or in a build that it includes.
        let own = &self.scripts.get(path)?.build;
        let build = |path: &str| {
            let home = folders(path).find(|f| self.builds.contains_key(*f));
            home.map(str::to_owned)
        };
        let mut near = all.iter().filter(|(path, _)| {
            build(path).is_some_and(|b| b == *own || self.builds[&b].users.contains(own))
        });
        let first = near.next()?;
        near.next().is_none().then_some(*first)
    }

    /// What a chain such as `libs.a.b` or an alias of a sort means.
    fn alias(&self, path: &str, sort: Option<&str>, name: &str) -> Option<&'a Value> {
        let (catalog, rest) = name.split_once('.')?;
        for home in self.homes(path) {
            let toml = match home.catalogs.get(catalog) {
                Some(toml) => Some(toml),
                // A variable that holds the only catalog.
                None if sort.is_some() && home.catalogs.len() == 1 => home.catalogs.values().next(),
                None => None,
            };
            let Some(aliases) = toml.and_then(|toml| self.aliases.get(toml)) else {
                continue;
            };
            if let Some(sort) = sort {
                return aliases.get(&(sort, rest)).copied();
            }
            let (sort, mut rest) = match rest.split_once('.') {
                Some(("versions", rest)) => ("version", rest),
                Some(("plugins", rest)) => ("plugin", rest),
                Some(("bundles", rest)) => ("bundle", rest),
                _ => ("library", rest),
            };
            loop {
                if let Some(found) = aliases.get(&(sort, rest)) {
                    return Some(found);
                }
                rest = rest.rsplit_once('.')?.0;
            }
        }
        None
    }

    /// Where a task is declared that a script names, for one of its projects.
    fn task(
        &self,
        path: &'a str,
        project: Option<&str>,
        name: &str,
        scope: &str,
    ) -> Option<&'a Value> {
        if let Some(scope) = project.and_then(|p| p.strip_prefix('=')) {
            return self.task(path, None, name, scope);
        }
        let own = self.scripts.get(path)?;
        let here = |scope: &str| {
            let all = self.tasks.get(&(path, name))?;
            let mut fit = all.iter().filter(|t| t.0 == scope);
            let first = fit.next()?;
            Some(fit.next().is_none().then_some(first.1))
        };
        let target = match project {
            Some(project) if project.starts_with(':') => Some(project.to_owned()),
            Some(project) => {
                let current = self.current(path, scope)?;
                Some(format!("{}:{project}", current.trim_end_matches(':')))
            }
            None => self.current(path, scope),
        };
        if project.is_none() {
            if let Some(found) = here(scope) {
                return found;
            }
            if matches!(scope, "+" | "*") {
                return here(if scope == "+" { "*" } else { "+" }).flatten();
            }
        }
        // All scripts that make the project.
        let mut found: Vec<&'a Value> = Vec::new();
        let mut open: Vec<&'a str> = Vec::new();
        match &target {
            Some(target) => {
                open.extend(self.build_file(&own.build, target));
                let root = self.build_file(&own.build, ":");
                let mut top: Vec<_> = root.into_iter().chain([path]).collect();
                top.dedup();
                for script in top {
                    for (scope, node) in self.tasks.get(&(script, name)).into_iter().flatten() {
                        if *scope == "*" || *scope == "+" && target != ":" || scope == target {
                            found.push(node);
                        }
                    }
                }
            }
            None => {
                open.push(path);
                open.extend(self.users.get(path).into_iter().flatten());
            }
        }
        let mut seen: FastSet<&str> = FastSet::default();
        while let Some(script) = open.pop().filter(|_| seen.len() < STEPS) {
            if !seen.insert(script) {
                continue;
            }
            for (scope, node) in self.tasks.get(&(script, name)).into_iter().flatten() {
                if scope.is_empty() {
                    found.push(node);
                }
            }
            open.extend(self.applied.get(script).into_iter().flatten());
        }
        let first = *found.first()?;
        found
            .iter()
            .all(|n| std::ptr::eq(*n, first))
            .then_some(first)
    }

    /// The declaration of a property, in the folder of the project or in the root.
    fn property(&self, path: &str, name: &str) -> Option<&'a Value> {
        let script = self.scripts.get(path)?;
        let mut places = vec![folder(path)];
        places.push(&script.build);
        let build = self.builds.get(&script.build);
        places.extend(
            build
                .into_iter()
                .flat_map(|b| b.users.iter().map(String::as_str)),
        );
        places.iter().find_map(|place| {
            let file = self.files.get(&join(place, "gradle.properties")?)?;
            let all = rows(&file["gradle"], "properties").filter(|row| row[0] == name);
            // The last line of a name counts.
            node(file, &all.last()?[1])
        })
    }
}

pub(super) fn link(files: &Files, out: &mut Out) {
    for file in files.values() {
        // Inside of a catalog
        let facts = &file["gradle"];
        for row in rows(facts, "inside") {
            let found = rows(facts, "aliases").find(|a| a[0] == row[1] && a[1] == row[2]);
            let ends = (node(file, &row[0]), found.and_then(|a| node(file, &a[2])));
            if let (Some(from), Some(to)) = ends {
                out.add(from, to, "references", &row[3], &row[4]);
            }
        }
    }
    let Some(index) = Index::new(files) else {
        return;
    };
    let script_node = |path: &str| index.scripts.get(path).map(|s| s.own);
    for (path, script) in &index.scripts {
        let (file, facts) = (script.file, script.facts);
        let owner = |place: &Value| node(file, place).unwrap_or(script.own);
        for row in rows(facts, "modules") {
            let found = row[0]
                .as_str()
                .and_then(|p| index.build_file(&script.build, p));
            if let (Some(module), Some(found)) = (node(file, &row[4]), found.and_then(script_node))
            {
                out.add(module, found, "references", &row[5], &row[6]);
            }
        }
        for row in rows(facts, "builds") {
            let inner = row[0].as_str().and_then(|p| join(&script.build, p));
            let Some(inner) = inner.and_then(|i| index.builds.get_key_value(&i)) else {
                continue;
            };
            let found = inner.1.settings.or_else(|| index.build_file(inner.0, ":"));
            if let Some(found) = found.and_then(script_node) {
                out.add(script.own, found, "imports", &row[1], &row[2]);
            }
        }
        for row in rows(facts, "tomls") {
            let toml = row[1].as_str().and_then(|p| join(&script.build, p));
            let toml = toml.and_then(|p| files.get(&p)).and_then(|f| file_node(f));
            if let Some(toml) = toml {
                out.add(script.own, toml, "imports", &row[2], &row[3]);
            }
        }
        // Those of a task first, since the same line can also name it.
        for row in rows(facts, "runs") {
            let (Some(how), Some(name), Some(scope)) =
                (row[0].as_str(), row[3].as_str(), row[5].as_str())
            else {
                continue;
            };
            let Some(found) = index.task(path, row[2].as_str(), name, scope) else {
                continue;
            };
            // The task that runs it, if this script declares it.
            let from = row[1]
                .as_str()
                .and_then(|from| index.task(path, None, from, scope));
            let from = from.filter(|n| n["filePath"] == **path);
            let kind = match how {
                "dependsOn" | "finalizedBy" => "calls",
                _ => "references",
            };
            out.add(
                from.unwrap_or(owner(&row[4])),
                found,
                kind,
                &row[6],
                &row[7],
            );
        }
        for row in rows(facts, "projects") {
            if let (Some(found), Some(kind)) = (index.project(path, row), row[0].as_str()) {
                out.add(owner(&row[3]), found, kind, &row[5], &row[6]);
            }
        }
        for row in rows(facts, "catalogs") {
            let found = row[1]
                .as_str()
                .and_then(|n| index.alias(path, row[0].as_str(), n));
            if let Some(found) = found {
                out.add(owner(&row[2]), found, "references", &row[3], &row[4]);
            }
        }
        for row in rows(facts, "plugins") {
            if let Some((_, found)) = row[0].as_str().and_then(|id| index.plugin(path, id)) {
                out.add(owner(&row[1]), found, "imports", &row[2], &row[3]);
            }
        }
        for row in rows(facts, "scripts") {
            if let Some(found) = index.script(path, row).and_then(script_node) {
                out.add(owner(&row[2]), found, "imports", &row[3], &row[4]);
            }
        }
        for row in rows(facts, "wants") {
            let found = row[0].as_str().and_then(|name| index.property(path, name));
            if let Some(found) = found {
                out.add(owner(&row[1]), found, "references", &row[2], &row[3]);
            }
        }
    }
}
