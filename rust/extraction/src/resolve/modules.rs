// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The project file that a JavaScript or TypeScript module name means: a relative path,
//! a package of the same repository by its `package.json`, or an alias of `tsconfig.json`.
//!
//! Git has no build output. An entry such as `dist/index.js` therefore means the source
//! that it is built from, by `outDir` and `rootDir` or by the usual layout.

use super::{list, script_module, Files, Outline};
use crate::files::{Fast, FastMap, Scripts};
use crate::value::{json, Map, Value};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::{PoisonError, RwLock};

const SCRIPT: &str = "typescript";
/// Directories that hold build output.
const BUILT: &[&str] = &[
    "dist", "lib", "build", "out", "output", "es", "esm", "cjs", "umd", "types", "typings",
];
/// The condition that stands for the source comes first.
const CONDITIONS: &[&str] = &[
    "source", "types", "typings", "import", "module", "node", "default", "require",
];
static NULL: Value = Value::Null;
const MAX_EXTENDS: usize = 8;
/// Parts of the known modules, so that threads seldom wait for each other.
const PARTS: usize = 64;

/// Known modules by directory and name.
type Found<'a> = FastMap<(String, String), Option<&'a Value>>;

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

/// A directory and all above it, the root as an empty string.
fn above(folder: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(folder), |f| match *f {
        "" => None,
        f => Some(f.rsplit_once('/').map_or("", |p| p.0)),
    })
}

/// JSON without comments and trailing commas, which `tsconfig.json` may have.
fn relaxed(text: &str) -> Option<Value> {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let (mut at, mut quoted) = (0, false);
    while at < bytes.len() {
        let rest = &bytes[at..];
        if quoted {
            let size = if rest[0] == b'\\' { 2 } else { 1 };
            quoted = rest[0] != b'"';
            plain.extend(&rest[..size.min(rest.len())]);
            at += size;
        } else if rest.starts_with(b"//") {
            at += rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
        } else if rest.starts_with(b"/*") {
            at += rest
                .windows(2)
                .skip(2)
                .position(|w| w == b"*/")
                .map_or(rest.len(), |i| i + 4);
        } else {
            quoted = rest[0] == b'"';
            if matches!(rest[0], b'}' | b']') {
                let end = plain.iter().rposition(|b: &u8| !b.is_ascii_whitespace());
                if end.is_some_and(|e| plain[e] == b',') {
                    plain.truncate(end.unwrap_or_default());
                }
            }
            plain.push(rest[0]);
            at += 1;
        }
    }
    serde_json::from_slice(&plain).ok()
}

/// All files that an entry can select, those for the source and for types first.
fn targets(value: &Value, found: &mut Vec<Value>) {
    if value.is_string() {
        found.push(value.clone());
    }
    list(value).for_each(|v| targets(v, found));
    if let Some(items) = value.as_object() {
        let mut items: Vec<_> = items.iter().collect();
        items.sort_by_key(|(name, _)| {
            let known = CONDITIONS.iter().position(|c| c == name);
            known.unwrap_or(match name.contains("source") {
                true => 0,
                false => CONDITIONS.len(),
            })
        });
        items.into_iter().for_each(|(_, v)| targets(v, found));
    }
}

/// `[name, files]` of each entry.
fn entries(map: &Map) -> Vec<Value> {
    let entry = |(name, value): (&str, &Value)| {
        let mut found = Vec::new();
        targets(value, &mut found);
        json!([name, found])
    };
    map.iter().map(entry).collect()
}

/// Whether a JSON file says what module names mean.
pub(crate) fn manifest(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "package.json"
        || name == "jsconfig.json"
        || name.starts_with("tsconfig") && name.ends_with(".json")
}

/// Keep what `Modules` needs of a manifest.
pub(crate) fn annotate(file: &mut Value, path: &str, source: &str) {
    if !manifest(path) {
        return;
    }
    let Some(data) = relaxed(source.trim_start_matches('\u{feff}')) else {
        return;
    };
    if path.ends_with("package.json") {
        let Some(name) = data["name"].as_str() else {
            return;
        };
        let mut main = Vec::new();
        for key in ["source", "types", "typings", "module", "main"] {
            targets(&data[key], &mut main);
        }
        let mut npm = json!({"name":name, "main":main});
        let exports = &data["exports"];
        npm["exports"] = match exports.as_object() {
            Some(map) if map.keys().any(|k| k.starts_with('.')) => entries(map).into(),
            _ if exports.is_null() => Value::Null,
            _ => entries(&Map::from_iter([(".".to_owned(), exports.clone())])).into(),
        };
        if let Some(map) = data["imports"].as_object() {
            npm["imports"] = entries(map).into();
        }
        file["npm"] = npm;
        return;
    }
    let options = &data["compilerOptions"];
    let mut config = Map::new();
    for (key, value) in [
        ("extends", &data["extends"]),
        ("baseUrl", &options["baseUrl"]),
        ("paths", &options["paths"]),
        ("outDir", &options["outDir"]),
        ("rootDir", &options["rootDir"]),
    ] {
        if !value.is_null() {
            config.insert(key.to_owned(), value.clone());
        }
    }
    file["tsconfig"] = config.into();
}

/// Files that the best pattern of `entries` gives for a name.
fn matching<'v>(
    entries: impl Iterator<Item = (&'v str, &'v Value)>,
    name: &str,
) -> Option<Vec<String>> {
    let mut best: Option<(usize, &str, &Value)> = None;
    for (pattern, files) in entries {
        let found = match pattern.split_once('*') {
            None if pattern == name => (usize::MAX, ""),
            Some((head, tail)) => {
                let rest = name.strip_prefix(head).and_then(|r| r.strip_suffix(tail));
                match rest.filter(|r| !r.is_empty()) {
                    Some(rest) => (head.len(), rest),
                    None => continue,
                }
            }
            _ => continue,
        };
        if best.is_none_or(|b| b.0 < found.0) {
            best = Some((found.0, found.1, files));
        }
    }
    let (_, rest, files) = best?;
    let files = list(files).filter_map(Value::as_str);
    Some(files.map(|f| f.replace('*', rest)).collect())
}

fn pairs(entries: &Value) -> impl Iterator<Item = (&str, &Value)> {
    list(entries).filter_map(|e| Some((e[0].as_str()?, &e[1])))
}

/// The files of a project with the modules that they name.
pub(super) struct Modules<'a> {
    files: &'a Files,
    /// Directory by package name, unless two have the name.
    scripts: Option<&'a Scripts>,
    packages: HashMap<&'a str, Option<&'a str>>,
    /// Modules that are no relative path. Each depends on the files alone.
    found: Vec<RwLock<Found<'a>>>,
}

impl Deref for Modules<'_> {
    type Target = Files;
    fn deref(&self) -> &Files {
        self.files
    }
}

impl<'a> Modules<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut packages = HashMap::new();
        for (path, file) in files {
            if let Some(name) = file["npm"]["name"].as_str() {
                packages
                    .entry(name)
                    .and_modify(|p| *p = None)
                    .or_insert(Some(folder(path)));
            }
        }
        Self {
            files,
            scripts: None,
            packages,
            found: (0..PARTS).map(|_| RwLock::default()).collect(),
        }
    }

    /// Files by path, for as long as the project.
    pub fn all(&self) -> &'a Files {
        self.files
    }

    pub fn get(&self, path: &str) -> Option<&'a Value> {
        self.files.get(path)
    }

    /// Lookups within a file of this project.
    pub fn outline(&self, file: &Value) -> &'a Outline {
        self.files.outline(file)
    }

    /// The same, with a place for what `script::reader` wrote about the files.
    pub fn with(files: &'a Files, scripts: &'a Scripts) -> Self {
        Self {
            scripts: Some(scripts),
            ..Self::new(files)
        }
    }

    /// What `script::reader` wrote about a file of this project.
    pub fn script(&self, file: &Value) -> &'a Value {
        self.scripts
            .map_or(&NULL, |scripts| scripts.of(self.files, file))
    }

    /// The file of module `spec` in the file `path`.
    pub fn find(&self, path: &str, spec: &str, language: &str) -> Option<&'a Value> {
        if let Some(found) = script_module(self.files, path, spec, language) {
            return Some(found);
        }
        if spec.is_empty() || spec.starts_with('/') || spec.contains([':', '\\']) {
            return None;
        }
        let from = folder(path);
        let key = (from.to_owned(), spec.to_owned());
        let mut hash = Fast::default();
        key.hash(&mut hash);
        let part = &self.found[(hash.finish() >> 40) as usize % PARTS];
        // A map is whole even if a thread stopped while it held the lock.
        let known = part.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = known.get(&key) {
            return *found;
        }
        drop(known);
        let found =
            if matches!(spec, "." | "..") || spec.starts_with("./") || spec.starts_with("../") {
                self.unbuilt(from, spec)
            } else if spec.starts_with('#') {
                self.internal(from, spec)
            } else {
                self.alias(from, spec).or_else(|| self.package(spec))
            };
        part.write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, found);
        found
    }

    /// A file by its path without or with an extension.
    fn file(&self, path: &str) -> Option<&'a Value> {
        let find = |path: &str| script_module(self.files, "", &format!("./{path}"), SCRIPT);
        let stem = [".d.ts", ".d.mts", ".d.cts"]
            .iter()
            .find_map(|end| path.strip_suffix(end));
        find(path).or_else(|| find(stem?))
    }

    /// The source of a file below `package`, which can be build output.
    fn source(&self, package: &str, target: &str) -> Option<&'a Value> {
        let path = join(package, target)?;
        if let Some(found) = self.file(&path) {
            return Some(found);
        }
        let inside = path.strip_prefix(package)?.trim_start_matches('/');
        for (config, own) in self.configs(package) {
            let options = &own["tsconfig"];
            let at = |key: &str| join(folder(config), options[key].as_str()?);
            let Some(out) = at("outDir").filter(|o| !o.is_empty()) else {
                continue;
            };
            let Some(rest) = path.strip_prefix(&out).and_then(|p| p.strip_prefix('/')) else {
                continue;
            };
            let root = at("rootDir").unwrap_or_else(|| package.to_owned());
            let source = join(&root, rest).and_then(|p| self.file(&p));
            if source.is_some() {
                return source;
            }
        }
        // A bundler can write `a.mjs` from `a.ts`.
        let ends = [
            (".d.mts", ".js"),
            (".d.cts", ".js"),
            (".mjs", ".js"),
            (".cjs", ".js"),
        ];
        let plain = ends
            .iter()
            .find_map(|(end, new)| Some(format!("{}{new}", inside.strip_suffix(end)?)));
        let found = self.built(package, inside);
        found.or_else(|| self.built(package, &plain?))
    }

    fn built(&self, package: &str, inside: &str) -> Option<&'a Value> {
        let parts: Vec<_> = inside.split('/').collect();
        if !BUILT.contains(&parts[0]) {
            return None;
        }
        (1..parts.len()).find_map(|skip| {
            let rest = parts[skip..].join("/");
            let source = join(package, &format!("src/{rest}"))?;
            self.file(&source)
                .or_else(|| self.file(&join(package, &rest)?))
        })
    }

    /// A relative path into build output.
    fn unbuilt(&self, from: &str, spec: &str) -> Option<&'a Value> {
        let path = join(from, spec)?;
        let package = above(folder(&path))
            .find(|dir| join(dir, "package.json").is_some_and(|p| self.files.contains_key(&p)))?;
        let inside = path.strip_prefix(package)?.trim_start_matches('/');
        self.source(package, inside)
    }

    /// `#name` by the `imports` of the own package.
    fn internal(&self, from: &str, spec: &str) -> Option<&'a Value> {
        let (package, own) = above(from)
            .find_map(|dir| Some((dir, self.files.get(&join(dir, "package.json")?)?)))?;
        let targets = matching(pairs(&own["npm"]["imports"]), spec)?;
        targets.iter().find_map(|t| self.source(package, t))
    }

    fn package(&self, spec: &str) -> Option<&'a Value> {
        let scope = usize::from(spec.starts_with('@'));
        let end = spec.match_indices('/').nth(scope).map(|m| m.0);
        let name = &spec[..end.unwrap_or(spec.len())];
        let package = (*self.packages.get(name)?)?;
        let own = &self.files.get(&join(package, "package.json")?)?["npm"];
        let inside = format!(".{}", &spec[name.len()..]);
        if own["exports"].is_array() {
            let targets = matching(pairs(&own["exports"]), &inside)?;
            return targets.iter().find_map(|t| self.source(package, t));
        }
        if inside != "." {
            let sources = [inside.clone(), format!("./src{}", &inside[1..])];
            return sources.iter().find_map(|t| self.source(package, t));
        }
        let main = list(&own["main"]).filter_map(Value::as_str);
        main.chain(["./index", "./src/index"])
            .find_map(|t| self.source(package, t))
    }

    /// Compiler settings in one directory, `tsconfig.json` first.
    fn configs(&self, folder: &str) -> Vec<(&'a str, &'a Value)> {
        let start = join(folder, "tsconfig").unwrap_or_default();
        let named = self.files.starting(&start);
        let mut found: Vec<_> = named
            .take_while(|(path, _)| path.starts_with(&start))
            .filter(|(path, _)| path.ends_with(".json") && !path[start.len()..].contains('/'))
            .collect();
        let script = join(folder, "jsconfig.json");
        found.extend(script.and_then(|p| self.files.get_key_value(&p)));
        found
            .sort_by_key(|(path, _)| !path.ends_with("/tsconfig.json") && *path != "tsconfig.json");
        found
    }

    /// A name by `paths` and `baseUrl` of the nearest settings that have them.
    fn alias(&self, from: &str, spec: &str) -> Option<&'a Value> {
        for dir in above(from) {
            let mut known = false;
            for (path, file) in self.configs(dir) {
                let found = self.mapped(path, file, spec, &mut known, 0);
                if found.is_some() {
                    return found;
                }
            }
            if known {
                return None;
            }
        }
        None
    }

    fn mapped(
        &self,
        path: &str,
        file: &'a Value,
        spec: &str,
        known: &mut bool,
        depth: usize,
    ) -> Option<&'a Value> {
        let options = &file["tsconfig"];
        let base = options["baseUrl"]
            .as_str()
            .and_then(|b| join(folder(path), b));
        if let Some(paths) = options["paths"].as_object() {
            *known = true;
            let paths = paths.iter();
            if let Some(targets) = matching(paths, spec) {
                let base = base.as_deref().unwrap_or(folder(path));
                return targets.iter().find_map(|target| {
                    let path = join(base, target)?;
                    let own = above(folder(&path)).find(|dir| {
                        join(dir, "package.json").is_some_and(|p| self.files.contains_key(&p))
                    });
                    self.file(&path).or_else(|| {
                        let own = own?;
                        let inside = path.strip_prefix(own)?.trim_start_matches('/');
                        self.source(own, inside)
                    })
                });
            }
        }
        if let Some(base) = &base {
            *known = true;
            let found = join(base, spec).and_then(|p| self.file(&p));
            if found.is_some() {
                return found;
            }
        }
        if depth == MAX_EXTENDS {
            return None;
        }
        let parents = &options["extends"];
        let parents = parents
            .as_str()
            .into_iter()
            .chain(list(parents).filter_map(Value::as_str));
        parents.filter(|p| p.starts_with('.')).find_map(|parent| {
            let path = join(folder(path), parent)?;
            let file = self.files.get_key_value(&path);
            let (path, file) =
                file.or_else(|| self.files.get_key_value(&format!("{path}.json")))?;
            self.mapped(path, file, spec, known, depth + 1)
        })
    }
}
